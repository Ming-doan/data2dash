//! Bounded NDJSON writer helpers for streaming worker query output.

use std::io::{self, Write};

use data2dash_protocol::worker::MAX_STREAM_LINE_BYTES;
use serde::Serialize;

/// Reusable line buffer capped below [`MAX_STREAM_LINE_BYTES`] so one huge row never buffers
/// past the protocol line cap or writes a partial row line to stdout.
pub(crate) struct BoundedLineWriter {
    buf: Vec<u8>,
    max_bytes: usize,
    overflowed: bool,
}

impl BoundedLineWriter {
    pub(crate) fn new() -> Self {
        Self::with_limit(MAX_STREAM_LINE_BYTES)
    }

    pub(crate) fn with_limit(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
            overflowed: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.buf.clear();
        self.overflowed = false;
    }

    pub(crate) fn reset_with_limit(&mut self, max_bytes: usize) {
        self.buf.clear();
        self.max_bytes = max_bytes;
        self.overflowed = false;
    }

    pub(crate) fn len(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub(crate) fn push_bytes(&mut self, data: &[u8]) -> std::result::Result<(), RowWriteError> {
        // Reserve 1 byte for the trailing `\n`.
        if self.buf.len().saturating_add(data.len()) >= self.max_bytes {
            self.overflowed = true;
            return Err(RowWriteError::RowTooLarge);
        }
        self.buf.extend_from_slice(data);
        Ok(())
    }

    pub(crate) fn push_byte(&mut self, byte: u8) -> std::result::Result<(), RowWriteError> {
        self.push_bytes(&[byte])
    }

    /// Writes `value` into the reusable buffer via a callback and flushes one `\n`-terminated
    /// line to `out`.
    pub(crate) fn write_line_with<F>(
        &mut self,
        out: &mut dyn Write,
        encode: F,
    ) -> std::result::Result<(), RowWriteError>
    where
        F: FnOnce(&mut Self) -> std::result::Result<(), RowWriteError>,
    {
        self.reset();
        encode(self)?;
        if self.buf.len() >= self.max_bytes {
            self.overflowed = true;
            return Err(RowWriteError::RowTooLarge);
        }
        self.buf.push(b'\n');
        out.write_all(&self.buf).map_err(RowWriteError::Io)?;
        out.flush().map_err(RowWriteError::Io)?;
        Ok(())
    }

    /// Serializes `value` into the reusable buffer and writes one `\n`-terminated line to `out`.
    pub(crate) fn write_row<T: Serialize>(
        &mut self,
        out: &mut dyn Write,
        value: &T,
    ) -> std::result::Result<(), RowWriteError> {
        self.reset();
        match serde_json::to_writer(&mut *self, value) {
            Ok(()) => {
                if self.buf.len() >= self.max_bytes {
                    self.overflowed = true;
                    return Err(RowWriteError::RowTooLarge);
                }
                self.buf.push(b'\n');
                out.write_all(&self.buf).map_err(RowWriteError::Io)?;
                out.flush().map_err(RowWriteError::Io)?;
                Ok(())
            }
            Err(err) => {
                if self.overflowed {
                    return Err(RowWriteError::RowTooLarge);
                }
                Err(RowWriteError::Unsupported(err.to_string()))
            }
        }
    }
}

impl Write for BoundedLineWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // Reserve 1 byte for the trailing `\n`.
        if self.buf.len().saturating_add(data.len()) >= self.max_bytes {
            self.overflowed = true;
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "row exceeds stream line limit",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum RowWriteError {
    RowTooLarge,
    Unsupported(String),
    Io(io::Error),
}

/// Writes one small control line (`StreamHeader` or `StreamEnd`) terminated by `\n` and flushes.
pub(crate) fn write_control_line<T: Serialize>(out: &mut dyn Write, value: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}
