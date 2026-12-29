//! Where Claude Code keeps one login.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::{
    agents::{AgentError, Env, base_env, key_env, login_home, make_home, text},
    launcher::Launcher,
    layout::DataLayout,
    secrets::SecretBytes,
    wizard::config_store::AuthMethod,
};

/// A Console login is a profile in `.config/anthropic`, outside of the settings folder.
pub(in crate::agents) const LOGIN_FILES: &[&str] = &[
    ".claude/.credentials.json",
    ".claude/.claude.json",
    ".config/anthropic",
];

/// The variables for Claude Code with the current login of `method`.
pub fn login_env(
    layout: &DataLayout,
    method: AuthMethod,
    key: Option<&SecretBytes>,
) -> Result<Env, AgentError> {
    env_in(&login_home(layout, method), method, key)
}

/// Creates the home of `method` when it is missing.
pub async fn prepare_home(
    launcher: &Launcher,
    layout: &DataLayout,
    method: AuthMethod,
) -> Result<(), AgentError> {
    make_home(launcher, layout, &login_home(layout, method), method).await
}

pub(in crate::agents) fn env_in(
    home: &Path,
    method: AuthMethod,
    key: Option<&SecretBytes>,
) -> Result<Env, AgentError> {
    let mut env = base_env(home);
    for (name, folder) in [
        ("CLAUDE_CONFIG_DIR", config_dir(home)),
        ("ANTHROPIC_CONFIG_DIR", home.join(".config/anthropic")),
    ] {
        env.push((name.to_owned(), Zeroizing::new(text(&folder))));
    }
    env.extend(key_env(method, key)?);
    Ok(env)
}

pub(in crate::agents) fn config_dir(home: &Path) -> PathBuf {
    home.join(".claude")
}
