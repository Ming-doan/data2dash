//! Bounded NDJSON writer helpers for streaming worker query output.

use std::io::{self, Write};

use data2dash_protocol::worker::MAX_STREAM_LINE_BYTES;
use serde::Serialize;

/// Reusable line buffer capped below [`MAX_STREAM_LINE_BYTES`] so one huge row never buffers
/// past the protocol line cap or writes a partial row line to stdout.
pub(crate) struct BoundedLineWriter {
    buf: Vec<u8>,
}

impl BoundedLineWriter {
    pub(crate) fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub(crate) fn reset(&mut self) {
        self.buf.clear();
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
                if self.buf.len() >= MAX_STREAM_LINE_BYTES {
                    return Err(RowWriteError::RowTooLarge);
                }
                self.buf.push(b'\n');
                out.write_all(&self.buf).map_err(RowWriteError::Io)?;
                out.flush().map_err(RowWriteError::Io)?;
                Ok(())
            }
            Err(err) => {
                if err.is_io() && self.buf.len().saturating_add(1) >= MAX_STREAM_LINE_BYTES {
                    return Err(RowWriteError::RowTooLarge);
                }
                Err(RowWriteError::RowTooLarge)
            }
        }
    }
}

impl Write for BoundedLineWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // Reserve 1 byte for the trailing `\n`.
        if self.buf.len().saturating_add(data.len()) >= MAX_STREAM_LINE_BYTES {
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
    Io(io::Error),
}

/// Writes one small control line (`StreamHeader` or `StreamEnd`) terminated by `\n` and flushes.
pub(crate) fn write_control_line<T: Serialize>(out: &mut dyn Write, value: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}
