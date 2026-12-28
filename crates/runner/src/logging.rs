//! Structured logging with stateless redaction of accidental secret leaks.

use std::{
    borrow::Cow,
    io::{self, Write},
};

use tracing::{Level, level_filters::LevelFilter};
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, fmt::MakeWriter, layer::SubscriberExt, util::SubscriberInitExt,
};
use zeroize::Zeroize;

const REDACTED: &str = "[REDACTED]";

/// Logs on standard output, at the levels of `D2D_LOG`. Libraries write messages and logins at the
/// debug and trace levels, so they never get below `info`.
pub fn init() {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .parse_lossy(std::env::var("D2D_LOG").unwrap_or_default());
    tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(|event| {
            event.target().starts_with("data2dash") || *event.level() <= Level::INFO
        }))
        .with(tracing_subscriber::fmt::layer().with_writer(RedactingMakeWriter))
        .init();
}

/// Scrubs URI credentials (`://user:pass@`) and `Bearer <token>` values from a log line.
pub fn redact_line(line: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied_until = 0;
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i..].starts_with(b"://") {
            let auth_start = i + 3;
            let auth_end = find_authority_end(bytes, auth_start);
            if let Some(at_rel) = bytes[auth_start..auth_end].iter().rposition(|&b| b == b'@')
                && at_rel > 0
            {
                let userinfo_end = auth_start + at_rel;
                if &line[auth_start..userinfo_end] != REDACTED {
                    out.push_str(&line[copied_until..auth_start]);
                    out.push_str(REDACTED);
                    copied_until = userinfo_end;
                }
                i = userinfo_end + 1;
                continue;
            }
            i = auth_start;
            continue;
        }

        if is_bearer_prefix(bytes, i) {
            let mut tok_start = i + 6;
            while tok_start < bytes.len() && matches!(bytes[tok_start], b' ' | b'\t') {
                tok_start += 1;
            }
            if tok_start > i + 6 {
                let tok_end = find_token_end(bytes, tok_start);
                if tok_end > tok_start && &line[tok_start..tok_end] != REDACTED {
                    out.push_str(&line[copied_until..tok_start]);
                    out.push_str(REDACTED);
                    copied_until = tok_end;
                    i = tok_end;
                    continue;
                }
            }
        }

        i += 1;
    }

    if copied_until == 0 {
        Cow::Borrowed(line)
    } else {
        out.push_str(&line[copied_until..]);
        Cow::Owned(out)
    }
}

fn find_authority_end(bytes: &[u8], start: usize) -> usize {
    let mut idx = start;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b.is_ascii_whitespace()
            || matches!(
                b,
                b'/' | b'?' | b'#' | b'"' | b'\'' | b')' | b']' | b'}' | b'>' | b',' | b';'
            )
        {
            break;
        }
        idx += 1;
    }
    idx
}

fn is_bearer_prefix(bytes: &[u8], pos: usize) -> bool {
    if pos > 0 {
        let prev = bytes[pos - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' {
            return false;
        }
    }
    bytes.get(pos..pos + 6).is_some_and(|slice| {
        slice.eq_ignore_ascii_case(b"bearer") && matches!(bytes.get(pos + 6), Some(b' ' | b'\t'))
    })
}

fn find_token_end(bytes: &[u8], start: usize) -> usize {
    let mut idx = start;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b.is_ascii_whitespace()
            || matches!(b, b'"' | b'\'' | b')' | b']' | b'}' | b'>' | b',' | b';')
        {
            break;
        }
        idx += 1;
    }
    idx
}

struct RedactingMakeWriter;

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter<io::StdoutLock<'static>>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(io::stdout().lock())
    }
}

struct RedactingWriter<W: Write> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            buf: Vec::new(),
        }
    }

    fn write_redacted_line(&mut self, line_bytes: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(line_bytes);
        let redacted = redact_line(&text);
        self.inner.write_all(redacted.as_bytes())
    }

    fn drain_complete_lines(&mut self) -> io::Result<()> {
        let mut start = 0;
        while let Some(rel) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel + 1;
            let line = self.buf[start..end].to_vec();
            self.write_redacted_line(&line)?;
            start = end;
        }
        if start > 0 {
            self.buf.drain(..start);
        }
        Ok(())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        self.drain_complete_lines()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.drain_complete_lines()?;
        if !self.buf.is_empty() {
            let rem = std::mem::take(&mut self.buf);
            let res = self.write_redacted_line(&rem);
            let mut rem = rem;
            rem.zeroize();
            res?;
        }
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush();
        self.buf.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_uri_passwords_and_bearer_tokens_without_altering_normal_logs() {
        let normal = "2026-12-28T10:00:00Z INFO data2dash_runner::client: online server=https://app.example.com";
        assert!(matches!(redact_line(normal), Cow::Borrowed(_)));
        assert_eq!(redact_line(normal), normal);

        let email = "contact user@example.com for access";
        assert_eq!(redact_line(email), email);

        let uri = "connecting postgres://alice:super-s3cret@db.example.com:5432/analytics?sslmode=require";
        assert_eq!(
            redact_line(uri),
            "connecting postgres://[REDACTED]@db.example.com:5432/analytics?sslmode=require"
        );

        let proxy = "proxy=http://bob:p%40ss@proxy.example.com:3128";
        assert_eq!(
            redact_line(proxy),
            "proxy=http://[REDACTED]@proxy.example.com:3128"
        );

        let bearer = r#"header="Authorization: Bearer sk_live_abc123.xyz" status=401"#;
        assert_eq!(
            redact_line(bearer),
            r#"header="Authorization: Bearer [REDACTED]" status=401"#
        );

        let lower_bearer = "auth=bearer tok-999";
        assert_eq!(redact_line(lower_bearer), "auth=bearer [REDACTED]");
    }

    #[test]
    fn writer_redacts_split_chunks_across_lines() {
        let mut sink = Vec::new();
        {
            let mut writer = RedactingWriter::new(&mut sink);
            writer.write_all(b"header Authorization: Bearer ").unwrap();
            writer.write_all(b"secret_token_value\n").unwrap();
            writer
                .write_all(b"url=postgres://u:pw@host.example.com/db\n")
                .unwrap();
        }
        let output = String::from_utf8(sink).unwrap();
        assert_eq!(
            output,
            "header Authorization: Bearer [REDACTED]\nurl=postgres://[REDACTED]@host.example.com/db\n"
        );
    }
}
