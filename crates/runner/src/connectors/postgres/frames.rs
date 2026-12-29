//! Length-checking stream wrapper for PostgreSQL backend wire messages.

use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::tls::{ChannelBinding, TlsConnect, TlsStream};

/// Maximum PostgreSQL backend message size allowed before refusing to read the body (32 MiB).
pub const MAX_PG_FRAME_BYTES: usize = 32 * 1024 * 1024;

const READ_BUF_BYTES: usize = 8 * 1024;

enum FrameState {
    Header {
        hdr: [u8; 5],
        filled: usize,
    },
    FlushHeader {
        hdr: [u8; 5],
        sent: usize,
        body_remaining: usize,
    },
    Body {
        remaining: usize,
    },
    Failed,
}

/// Wraps a PostgreSQL wire stream (plaintext TCP or post-handshake TLS) and inspects every
/// backend message's 5-byte header (`[tag, len_be32]`) before any byte of that message is
/// forwarded to `tokio-postgres`.
pub struct FrameGuard<S> {
    inner: S,
    max_frame_bytes: usize,
    rejected: Arc<AtomicUsize>,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    state: FrameState,
}

impl<S> FrameGuard<S> {
    #[must_use]
    pub fn new(inner: S, max_frame_bytes: usize, rejected: Arc<AtomicUsize>) -> Self {
        Self {
            inner,
            max_frame_bytes,
            rejected,
            buf: vec![0u8; READ_BUF_BYTES],
            pos: 0,
            len: 0,
            state: FrameState::Header {
                hdr: [0; 5],
                filled: 0,
            },
        }
    }

    fn copy_out(dst: &mut ReadBuf<'_>, src: &[u8]) -> usize {
        let n = src.len().min(dst.remaining());
        dst.put_slice(&src[..n]);
        n
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for FrameGuard<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let before = out.filled().len();

        loop {
            if matches!(this.state, FrameState::Failed) {
                if out.filled().len() > before {
                    return Poll::Ready(Ok(()));
                }
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "PostgreSQL message rejected by frame guard",
                )));
            }

            if out.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }

            match this.state {
                FrameState::FlushHeader {
                    hdr,
                    sent,
                    body_remaining,
                } => {
                    let n = Self::copy_out(out, &hdr[sent..]);
                    if sent + n < 5 {
                        this.state = FrameState::FlushHeader {
                            hdr,
                            sent: sent + n,
                            body_remaining,
                        };
                        return Poll::Ready(Ok(()));
                    }
                    this.state = if body_remaining == 0 {
                        FrameState::Header {
                            hdr: [0; 5],
                            filled: 0,
                        }
                    } else {
                        FrameState::Body {
                            remaining: body_remaining,
                        }
                    };
                }
                FrameState::Body { remaining } => {
                    if this.pos < this.len {
                        let avail = (this.len - this.pos).min(remaining);
                        let n = Self::copy_out(out, &this.buf[this.pos..this.pos + avail]);
                        this.pos += n;
                        if this.pos == this.len {
                            this.pos = 0;
                            this.len = 0;
                        }
                        this.state = if n == remaining {
                            FrameState::Header {
                                hdr: [0; 5],
                                filled: 0,
                            }
                        } else {
                            FrameState::Body {
                                remaining: remaining - n,
                            }
                        };
                    } else if remaining >= out.remaining() {
                        let prev = out.filled().len();
                        match Pin::new(&mut this.inner).poll_read(cx, out) {
                            Poll::Pending => {
                                return if out.filled().len() > before {
                                    Poll::Ready(Ok(()))
                                } else {
                                    Poll::Pending
                                };
                            }
                            Poll::Ready(Err(err)) => {
                                return if out.filled().len() > before {
                                    Poll::Ready(Ok(()))
                                } else {
                                    Poll::Ready(Err(err))
                                };
                            }
                            Poll::Ready(Ok(())) => {
                                let read_now = out.filled().len() - prev;
                                if read_now == 0 {
                                    return Poll::Ready(Ok(()));
                                }
                                this.state = if read_now == remaining {
                                    FrameState::Header {
                                        hdr: [0; 5],
                                        filled: 0,
                                    }
                                } else {
                                    FrameState::Body {
                                        remaining: remaining - read_now,
                                    }
                                };
                                return Poll::Ready(Ok(()));
                            }
                        }
                    } else {
                        let mut rb = ReadBuf::new(&mut this.buf);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                            Poll::Pending => {
                                return if out.filled().len() > before {
                                    Poll::Ready(Ok(()))
                                } else {
                                    Poll::Pending
                                };
                            }
                            Poll::Ready(Err(err)) => {
                                return if out.filled().len() > before {
                                    Poll::Ready(Ok(()))
                                } else {
                                    Poll::Ready(Err(err))
                                };
                            }
                            Poll::Ready(Ok(())) => {
                                let n = rb.filled().len();
                                if n == 0 {
                                    return Poll::Ready(Ok(()));
                                }
                                this.pos = 0;
                                this.len = n;
                            }
                        }
                    }
                }
                FrameState::Header {
                    mut hdr,
                    mut filled,
                } => {
                    if this.pos < this.len {
                        let take = (5 - filled).min(this.len - this.pos);
                        hdr[filled..filled + take]
                            .copy_from_slice(&this.buf[this.pos..this.pos + take]);
                        this.pos += take;
                        if this.pos == this.len {
                            this.pos = 0;
                            this.len = 0;
                        }
                        filled += take;
                        if filled < 5 {
                            this.state = FrameState::Header { hdr, filled };
                            continue;
                        }
                        let raw_len = i32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
                        if raw_len < 4 {
                            this.state = FrameState::Failed;
                            this.pos = 0;
                            this.len = 0;
                            continue;
                        }
                        let msg_len = raw_len as usize;
                        if msg_len > this.max_frame_bytes {
                            this.rejected.store(msg_len, Ordering::Relaxed);
                            this.state = FrameState::Failed;
                            this.pos = 0;
                            this.len = 0;
                            continue;
                        }
                        this.state = FrameState::FlushHeader {
                            hdr,
                            sent: 0,
                            body_remaining: msg_len - 4,
                        };
                    } else {
                        let mut rb = ReadBuf::new(&mut this.buf);
                        match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                            Poll::Pending => {
                                this.state = FrameState::Header { hdr, filled };
                                return if out.filled().len() > before {
                                    Poll::Ready(Ok(()))
                                } else {
                                    Poll::Pending
                                };
                            }
                            Poll::Ready(Err(err)) => {
                                this.state = FrameState::Header { hdr, filled };
                                return if out.filled().len() > before {
                                    Poll::Ready(Ok(()))
                                } else {
                                    Poll::Ready(Err(err))
                                };
                            }
                            Poll::Ready(Ok(())) => {
                                let n = rb.filled().len();
                                if n == 0 {
                                    this.state = FrameState::Header { hdr, filled };
                                    return Poll::Ready(Ok(()));
                                }
                                this.pos = 0;
                                this.len = n;
                                this.state = FrameState::Header { hdr, filled };
                            }
                        }
                    }
                }
                FrameState::Failed => unreachable!(),
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for FrameGuard<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }
}

impl<S: TlsStream + Unpin> TlsStream for FrameGuard<S> {
    fn channel_binding(&self) -> ChannelBinding {
        self.inner.channel_binding()
    }
}

/// Wraps an inner `TlsConnect` so `FrameGuard` sits *after* the TLS handshake and preserves
/// channel-binding material.
pub struct GuardedTlsConnect<T> {
    inner: T,
    max_frame_bytes: usize,
    rejected: Arc<AtomicUsize>,
}

impl<T> GuardedTlsConnect<T> {
    #[must_use]
    pub fn new(inner: T, max_frame_bytes: usize, rejected: Arc<AtomicUsize>) -> Self {
        Self {
            inner,
            max_frame_bytes,
            rejected,
        }
    }
}

impl<S, T> TlsConnect<S> for GuardedTlsConnect<T>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    T: TlsConnect<S> + Send + 'static,
    T::Future: Send + 'static,
    T::Stream: Send + 'static,
    T::Error: Send + 'static,
{
    type Stream = FrameGuard<T::Stream>;
    type Error = T::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Stream, Self::Error>> + Send>>;

    fn connect(self, stream: S) -> Self::Future {
        let max_frame_bytes = self.max_frame_bytes;
        let rejected = self.rejected;
        let fut = self.inner.connect(stream);
        Box::pin(async move {
            let tls_stream = fut.await?;
            Ok(FrameGuard::new(tls_stream, max_frame_bytes, rejected))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    struct ChunkedReader {
        chunks: Vec<Vec<u8>>,
        idx: usize,
        fail_after: bool,
    }

    impl AsyncRead for ChunkedReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.idx >= self.chunks.len() {
                if self.fail_after {
                    return Poll::Ready(Err(io::Error::other("body should never be read")));
                }
                return Poll::Ready(Ok(()));
            }
            let idx = self.idx;
            let chunk = &self.chunks[idx];
            let n = chunk.len().min(buf.remaining());
            buf.put_slice(&chunk[..n]);
            if n == chunk.len() {
                self.idx += 1;
            } else {
                self.chunks[idx] = chunk[n..].to_vec();
            }
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for ChunkedReader {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    fn pg_frame(tag: u8, body: &[u8]) -> Vec<u8> {
        let len = i32::try_from(4 + body.len()).unwrap();
        let mut out = Vec::with_capacity(5 + body.len());
        out.push(tag);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    #[tokio::test]
    async fn messages_split_at_every_header_byte_pass_verbatim() {
        let mut wire = pg_frame(b'1', &[]);
        wire.extend_from_slice(&pg_frame(b'D', b"hello-pg"));
        wire.extend_from_slice(&pg_frame(b'Z', b"I"));

        let chunks = wire.iter().map(|&b| vec![b]).collect();
        let reader = ChunkedReader {
            chunks,
            idx: 0,
            fail_after: false,
        };
        let rejected = Arc::new(AtomicUsize::new(0));
        let mut guard = FrameGuard::new(reader, 1024, Arc::clone(&rejected));

        let mut got = Vec::new();
        guard.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, wire);
        assert_eq!(rejected.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn refuses_message_length_below_four() {
        for bad_len in [3i32, 0, -1] {
            let mut hdr = vec![b'D'];
            hdr.extend_from_slice(&bad_len.to_be_bytes());
            let reader = ChunkedReader {
                chunks: vec![hdr],
                idx: 0,
                fail_after: true,
            };
            let rejected = Arc::new(AtomicUsize::new(0));
            let mut guard = FrameGuard::new(reader, 1024, Arc::clone(&rejected));
            let mut out = Vec::new();
            let err = guard.read_to_end(&mut out).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(out.is_empty());
            assert_eq!(rejected.load(Ordering::Relaxed), 0);
        }
    }

    #[tokio::test]
    async fn refuses_oversized_frame_by_header_before_reading_body() {
        let valid = pg_frame(b'T', b"cols");
        let mut oversized_hdr = vec![b'D'];
        oversized_hdr.extend_from_slice(&300_000_000i32.to_be_bytes());
        let mut wire = valid.clone();
        wire.extend_from_slice(&oversized_hdr);

        let reader = ChunkedReader {
            chunks: vec![wire],
            idx: 0,
            fail_after: true,
        };
        let rejected = Arc::new(AtomicUsize::new(0));
        let mut guard = FrameGuard::new(reader, 32 * 1024 * 1024, Arc::clone(&rejected));

        let mut first = vec![0u8; 64];
        let n = guard.read(&mut first).await.unwrap();
        assert_eq!(&first[..n], valid.as_slice());

        let mut second = vec![0u8; 64];
        let err = guard.read(&mut second).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(rejected.load(Ordering::Relaxed), 300_000_000);
    }
}
