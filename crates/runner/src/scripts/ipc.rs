//! Nonce-framed stdin/stdout JSON-RPC wire types, byte pre-checks, and bounded stream readers.

use std::collections::HashMap;

use data2dash_protocol::scripts::{ScriptErrorCode, ScriptLogLevel};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::error::ScriptError;

/// Maximum length of a single stdout line read from Deno (2 MiB).
pub const MAX_IPC_LINE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum total bytes of unframed (non-nonce) stdout lines accepted before terminating the child.
pub const MAX_UNFRAMED_STDOUT_BYTES: usize = 1024 * 1024;
/// Maximum stderr bytes retained for crash diagnostics.
pub const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Maximum JSON nesting depth allowed in any script message or returned row.
pub const MAX_JSON_DEPTH: usize = 64;

#[derive(Serialize)]
pub struct InitPayload<'a> {
    pub nonce: &'a str,
    pub code: &'a str,
    pub params: &'a serde_json::Map<String, Value>,
    pub limits: InitLimits,
}

#[derive(Serialize)]
pub struct InitLimits {
    pub max_rows: usize,
    pub max_result_bytes: usize,
}

#[derive(Debug)]
pub enum DenoStdoutFrame {
    Req {
        id: u64,
        method: String,
        params: Option<Box<RawValue>>,
    },
    Log {
        level: String,
        message: String,
    },
    RowChunk {
        rows: Box<RawValue>,
    },
    Done {
        rows: Option<Box<RawValue>>,
        truncated: bool,
    },
    Error {
        code: String,
        message: String,
        line: Option<u32>,
        column: Option<u32>,
    },
}

#[derive(Deserialize)]
struct RawStdoutFrame {
    #[serde(rename = "type")]
    kind: String,
    id: Option<u64>,
    method: Option<String>,
    #[serde(default)]
    params: Option<Box<RawValue>>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    rows: Option<Box<RawValue>>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    code: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
}

impl DenoStdoutFrame {
    /// Parses a stdout JSON line without materializing nested `rows` or `params` into a `Value` tree.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let parsed: RawStdoutFrame = serde_json::from_str(raw).ok()?;
        match parsed.kind.as_str() {
            "req" => Some(Self::Req {
                id: parsed.id?,
                method: parsed.method?,
                params: parsed.params,
            }),
            "log" => Some(Self::Log {
                level: parsed.level.unwrap_or_default(),
                message: parsed.message.unwrap_or_default(),
            }),
            "row_chunk" => Some(Self::RowChunk { rows: parsed.rows? }),
            "done" => Some(Self::Done {
                rows: parsed.rows,
                truncated: parsed.truncated,
            }),
            "error" => Some(Self::Error {
                code: parsed.code.unwrap_or_default(),
                message: parsed.message.unwrap_or_default(),
                line: parsed.line,
                column: parsed.column,
            }),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct DenoFetchParams {
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub body_b64: Option<String>,
}

fn default_method() -> String {
    "GET".to_owned()
}

#[derive(Debug, Deserialize)]
pub struct DenoQueryParams {
    pub name: String,
    #[serde(default)]
    pub params: serde_json::Map<String, Value>,
}

#[derive(Serialize)]
pub struct RunnerReply {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RunnerRpcError>,
}

#[derive(Serialize)]
pub struct RunnerRpcError {
    pub code: &'static str,
    pub message: String,
}

/// Linear O(N) byte pre-check ensuring JSON nesting depth does not exceed `max_depth` before
/// `serde_json` parses into any structures.
pub fn check_json_depth(bytes: &[u8], max_depth: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max_depth {
                    return false;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    true
}

/// Generates a random 128-bit lowercase hex nonce.
pub fn generate_nonce() -> Result<String, ScriptError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| ScriptError::new(ScriptErrorCode::Internal, "failed to generate IPC nonce"))?;
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

#[must_use]
pub fn parse_log_level(raw: &str) -> ScriptLogLevel {
    match raw {
        "debug" => ScriptLogLevel::Debug,
        "warn" => ScriptLogLevel::Warn,
        "error" => ScriptLogLevel::Error,
        _ => ScriptLogLevel::Info,
    }
}

#[must_use]
pub fn parse_script_error_code(raw: &str) -> ScriptErrorCode {
    match raw {
        "syntax_error" => ScriptErrorCode::SyntaxError,
        "invalid_return" => ScriptErrorCode::InvalidReturn,
        "permission_denied" => ScriptErrorCode::PermissionDenied,
        "host_not_approved" => ScriptErrorCode::HostNotApproved,
        "blocked_address" => ScriptErrorCode::BlockedAddress,
        "invalid_url" => ScriptErrorCode::InvalidUrl,
        "redirect_blocked" => ScriptErrorCode::RedirectBlocked,
        "too_many_requests" => ScriptErrorCode::TooManyRequests,
        "response_too_large" => ScriptErrorCode::ResponseTooLarge,
        "fetch_failed" => ScriptErrorCode::FetchFailed,
        "query_failed" => ScriptErrorCode::QueryFailed,
        "timeout" => ScriptErrorCode::Timeout,
        "memory_limit" => ScriptErrorCode::MemoryLimit,
        "cancelled" => ScriptErrorCode::Cancelled,
        _ => ScriptErrorCode::RuntimeError,
    }
}

/// Bounded newline-delimited reader that searches only newly arrived bytes (O(N)) and never
/// allocates more than `max_line_bytes` for one line.
pub struct BoundedLineReader<R> {
    reader: R,
    buf: Vec<u8>,
    search_from: usize,
    max_line_bytes: usize,
    eof: bool,
}

impl<R: AsyncRead + Unpin> BoundedLineReader<R> {
    pub fn new(reader: R, max_line_bytes: usize) -> Self {
        Self {
            reader,
            buf: Vec::with_capacity(16 * 1024),
            search_from: 0,
            max_line_bytes,
            eof: false,
        }
    }

    pub async fn next_line(&mut self) -> Result<Option<String>, LineReadError> {
        loop {
            if let Some(rel) = self.buf[self.search_from..]
                .iter()
                .position(|&b| b == b'\n')
            {
                let nl = self.search_from + rel;
                let line_bytes: Vec<u8> = self.buf.drain(..=nl).collect();
                self.search_from = 0;
                let trimmed = line_bytes.strip_suffix(b"\n").unwrap_or(&line_bytes);
                let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
                return Ok(Some(String::from_utf8_lossy(trimmed).into_owned()));
            }
            self.search_from = self.buf.len();

            if self.eof {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let rem = std::mem::take(&mut self.buf);
                self.search_from = 0;
                return Ok(Some(String::from_utf8_lossy(&rem).into_owned()));
            }
            if self.buf.len() >= self.max_line_bytes {
                return Err(LineReadError::LineTooLong);
            }
            let mut chunk = [0u8; 8192];
            let n = self
                .reader
                .read(&mut chunk)
                .await
                .map_err(LineReadError::Io)?;
            if n == 0 {
                self.eof = true;
            } else {
                if self.buf.len() + n > self.max_line_bytes {
                    return Err(LineReadError::LineTooLong);
                }
                self.buf.extend_from_slice(&chunk[..n]);
            }
        }
    }
}

#[derive(Debug)]
pub enum LineReadError {
    LineTooLong,
    Io(std::io::Error),
}

/// Reads `stderr` up to `MAX_STDERR_BYTES`, keeping the tail if more is emitted.
pub async fn read_stderr_tail<R: AsyncRead + Unpin>(mut reader: R) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_STDERR_BYTES * 2 {
                    let keep_from = buf.len() - MAX_STDERR_BYTES;
                    buf.drain(..keep_from);
                }
            }
        }
    }
    if buf.len() > MAX_STDERR_BYTES {
        let keep_from = buf.len() - MAX_STDERR_BYTES;
        buf.drain(..keep_from);
    }
    String::from_utf8_lossy(&buf).into_owned()
}
