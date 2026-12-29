//! Where Codex keeps one login.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::{
    agents::{AgentError, Env, base_env, key_env, text},
    secrets::SecretBytes,
    wizard::config_store::AuthMethod,
};

pub(in crate::agents) const LOGIN_FILES: &[&str] = &[".codex/auth.json", ".codex/config.toml"];

pub(in crate::agents) fn env_in(
    home: &Path,
    method: AuthMethod,
    key: Option<&SecretBytes>,
) -> Result<Env, AgentError> {
    let mut env = base_env(home);
    let folder = Zeroizing::new(text(&config_dir(home)));
    env.push(("CODEX_HOME".to_owned(), folder));
    env.extend(key_env(method, key)?);
    Ok(env)
}

/// Codex refuses to start when `CODEX_HOME` does not exist.
pub(in crate::agents) fn config_dir(home: &Path) -> PathBuf {
    home.join(".codex")
}
