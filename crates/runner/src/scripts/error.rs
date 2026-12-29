//! Script execution errors and sanitization so runner paths, nonces, and internal addresses
//! never reach user-facing error texts.

use std::path::Path;

use data2dash_protocol::{
    Failure,
    scripts::{ScriptErrorCode, ScriptErrorDetail},
    sources::ErrorPosition,
};

use crate::net::{FetchError, HostError};

const MAX_ERROR_MESSAGE_BYTES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct ScriptError {
    pub code: ScriptErrorCode,
    pub message: String,
    pub position: Option<ErrorPosition>,
}

impl ScriptError {
    #[must_use]
    pub fn new(code: ScriptErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            position: None,
        }
    }

    #[must_use]
    pub fn with_position(mut self, position: Option<ErrorPosition>) -> Self {
        self.position = position;
        self
    }

    #[must_use]
    pub fn to_failure(self) -> Failure {
        let code = self.code.as_str().to_owned();
        let message = self.message;
        let detail = ScriptErrorDetail {
            code: self.code,
            message: message.clone(),
            position: self.position,
        };
        let mut failure = Failure::new(code, message);
        if let Ok(details) = serde_json::to_value(detail) {
            failure = failure.with_details(details);
        }
        failure
    }
}

impl From<HostError> for ScriptError {
    fn from(err: HostError) -> Self {
        let code = match err {
            HostError::InvalidHost | HostError::InvalidUrl | HostError::UnsupportedSchemeOrPort => {
                ScriptErrorCode::InvalidUrl
            }
            HostError::BlockedAddress => ScriptErrorCode::BlockedAddress,
        };
        Self::new(code, err.to_string())
    }
}

impl From<FetchError> for ScriptError {
    fn from(err: FetchError) -> Self {
        let code = match err {
            FetchError::InvalidUrl
            | FetchError::UnsupportedSchemeOrPort
            | FetchError::InvalidRequest => ScriptErrorCode::InvalidUrl,
            FetchError::HostNotApproved => ScriptErrorCode::HostNotApproved,
            FetchError::BlockedAddress => ScriptErrorCode::BlockedAddress,
            FetchError::RedirectBlocked(_) => ScriptErrorCode::RedirectBlocked,
            FetchError::TooManyRequests => ScriptErrorCode::TooManyRequests,
            FetchError::RequestTooLarge | FetchError::ResponseTooLarge => {
                ScriptErrorCode::ResponseTooLarge
            }
            FetchError::Timeout => ScriptErrorCode::Timeout,
            FetchError::Cancelled => ScriptErrorCode::Cancelled,
            FetchError::RequestFailed | FetchError::ProxyBypassedFailed => {
                ScriptErrorCode::FetchFailed
            }
        };
        Self::new(code, err.to_string())
    }
}

/// Scrubs runner filesystem paths, the IPC nonce, ANSI terminal escapes, `data:` URLs, and
/// `file://` URIs from an untrusted error message before returning it to the user.
#[must_use]
pub fn sanitize_user_message(
    raw: &str,
    nonce: &str,
    sandbox_dir: &Path,
    deno_bin: &Path,
) -> String {
    let mut out = strip_ansi(raw);
    if !nonce.is_empty() {
        out = out.replace(nonce, "[redacted]");
    }
    let sandbox_str = sandbox_dir.to_string_lossy();
    if !sandbox_str.is_empty() {
        out = out.replace(sandbox_str.as_ref(), "<sandbox>");
    }
    let deno_str = deno_bin.to_string_lossy();
    if !deno_str.is_empty() {
        out = out.replace(deno_str.as_ref(), "deno");
    }
    out = scrub_data_urls(&out);
    out = scrub_prefix(&out, "file://", "<sandbox>");
    out = scrub_prefix(&out, "/var/lib/data2dash", "<runner>");
    out = scrub_prefix(&out, "/run/data2dash", "<runner>");
    out = scrub_prefix(&out, "/usr/local/", "<runner>/");

    if out.len() > MAX_ERROR_MESSAGE_BYTES {
        let mut end = MAX_ERROR_MESSAGE_BYTES;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push_str("...");
    }
    out
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_data_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("data:application/typescript") {
        out.push_str(&rest[..idx]);
        out.push_str("<script>");
        let after = &rest[idx + "data:application/typescript".len()..];
        let token_end = after
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '>'))
            .unwrap_or(after.len());
        let token = &after[..token_end];
        if let Some(colon) = find_line_col_suffix(token) {
            out.push_str(&token[colon..]);
        }
        rest = &after[token_end..];
    }
    out.push_str(rest);
    out
}

fn scrub_prefix(input: &str, prefix: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        out.push_str(&rest[..idx]);
        out.push_str(replacement);
        let after = &rest[idx + prefix.len()..];
        let token_end = after
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | ',' | ';'))
            .unwrap_or(after.len());
        // Preserve trailing `:line:col` if it came after `file://`.
        let token = &after[..token_end];
        if let Some(colon) = find_line_col_suffix(token) {
            out.push_str(&token[colon..]);
        }
        rest = &after[token_end..];
    }
    out.push_str(rest);
    out
}

fn find_line_col_suffix(token: &str) -> Option<usize> {
    let parts: Vec<&str> = token.rsplitn(3, ':').collect();
    if parts.len() == 3
        && !parts[0].is_empty()
        && !parts[1].is_empty()
        && parts[0].bytes().all(|b| b.is_ascii_digit())
        && parts[1].bytes().all(|b| b.is_ascii_digit())
    {
        let suffix_len = parts[0].len() + 1 + parts[1].len() + 1;
        return Some(token.len() - suffix_len);
    }
    None
}
