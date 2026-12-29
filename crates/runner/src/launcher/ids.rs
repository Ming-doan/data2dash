//! Fixed Linux UID/GID constants and environment variable allow-list validation.

pub const D2D_UID: u32 = 10001;
pub const D2D_GID: u32 = 10001;

pub const AGENT_UID: u32 = 10002;
pub const AGENT_GID: u32 = 10002;

pub const SANDBOX_UID: u32 = 10003;
pub const SANDBOX_GID: u32 = 10003;

pub const SCRIPT_UID_MIN: u32 = 10100;
pub const SCRIPT_UID_MAX: u32 = 10103;
pub const SCRIPT_SLOTS: usize = (SCRIPT_UID_MAX - SCRIPT_UID_MIN + 1) as usize;

pub const PROJECT_GID_MIN: u32 = 20000;
pub const PROJECT_GID_MAX: u32 = 59999;

/// Environment variable names and prefixes never forwarded to `agent` or `sandbox` children.
const BLOCKED_EXACT: &[&str] = &["BASH_ENV", "ENV", "IFS"];
const BLOCKED_PREFIXES: &[&str] = &["D2D_", "LD_", "DYLD_"];

/// Returns `true` if `key` is safe to pass into a child process environment.
#[must_use]
pub fn is_env_key_allowed(key: &str) -> bool {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return false;
    }
    if BLOCKED_EXACT.contains(&key) {
        return false;
    }
    !BLOCKED_PREFIXES
        .iter()
        .any(|&prefix| key.starts_with(prefix))
}
