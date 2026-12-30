//! The AI programs, and the separate home of each sign-in method.

mod adapter;
mod chats;
pub mod claude;
pub mod codex;
mod error;
mod probe;
#[cfg(test)]
mod tests;
pub mod tools;
mod turns;

use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub use self::{
    adapter::{AgentAdapter, AgentEvent, Login, SessionId, ToolServer, Turn},
    chats::{ChatRow, Chats},
    error::AgentError,
    probe::{Reply, ask, signed_in},
    turns::{Agents, RunningTurn, TurnLimits},
};
use crate::{
    launcher::{
        Launcher,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    layout::DataLayout,
    secrets::SecretBytes,
    wizard::config_store::{AgentKind, AiConfig, AuthMethod, load_api_key},
};

/// Variables for a child process.
pub type Env = Vec<(String, Zeroizing<String>)>;

/// Settings of the network and the terminal that the AI programs need too.
const PASSED_ON: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "TERM",
];

/// The home folder of one sign-in method. No two methods share a file, so a program can never
/// continue with the login of another method.
#[must_use]
pub fn login_home(layout: &DataLayout, method: AuthMethod) -> PathBuf {
    layout.agent_home_dir().join(method.as_str())
}

/// The sign-in that is set up, with its stored key.
pub fn stored_login(layout: &DataLayout, config: &AiConfig) -> Result<Login, AgentError> {
    let method = config.auth_method;
    let key = load_api_key(&layout.secrets_dir(), method)
        .map_err(|error| AgentError::Failed(format!("cannot read the stored key: {error}")))?;
    Ok(Login {
        method,
        home: login_home(layout, method),
        key,
        provider_url: config.provider_url.clone(),
        model: config.model.clone(),
    })
}

/// Where a new sign-in is tried, so that the working one stays until the new one is checked.
#[must_use]
pub fn draft_home(layout: &DataLayout, method: AuthMethod) -> PathBuf {
    layout
        .agent_home_dir()
        .join(format!("{}.draft", method.as_str()))
}

/// The variables for a program that uses the login of `method` in `home`.
pub fn env_in(
    home: &Path,
    method: AuthMethod,
    key: Option<&SecretBytes>,
) -> Result<Env, AgentError> {
    match method.agent() {
        AgentKind::Claude => claude::home::env_in(home, method, key),
        AgentKind::Codex => codex::home::env_in(home, method, key),
    }
}

/// Creates an empty draft home, without what an earlier try left there.
pub async fn new_draft(
    launcher: &Launcher,
    layout: &DataLayout,
    method: AuthMethod,
) -> Result<(), AgentError> {
    drop_draft(launcher, layout, method).await?;
    make_home(launcher, layout, &draft_home(layout, method), method).await
}

pub async fn drop_draft(
    launcher: &Launcher,
    layout: &DataLayout,
    method: AuthMethod,
) -> Result<(), AgentError> {
    let draft = draft_home(layout, method);
    run_as_agent(launcher, layout, r#"rm -rf "$1""#, vec![text(&draft)]).await
}

/// Puts the login of the draft in the place of the current one. Everything else in the current
/// home, such as earlier sessions, stays.
pub async fn keep_draft(
    launcher: &Launcher,
    layout: &DataLayout,
    method: AuthMethod,
) -> Result<(), AgentError> {
    let home = login_home(layout, method);
    make_home(launcher, layout, &home, method).await?;
    let script = r#"
        draft=$1 home=$2
        shift 2
        for path in "$@"; do
            # A file is replaced in one step. Only a folder has to go first.
            if [ -d "$home/$path" ] || [ ! -e "$draft/$path" ]; then
                rm -rf "$home/$path"
            fi
            if [ -e "$draft/$path" ]; then
                mkdir -p "$(dirname "$home/$path")"
                mv -f "$draft/$path" "$home/$path"
            fi
        done
        rm -rf "$draft""#;
    let mut args = vec![text(&draft_home(layout, method)), text(&home)];
    args.extend(login_files(method).iter().map(|path| (*path).to_owned()));
    run_as_agent(launcher, layout, script, args).await
}

/// Creates the home with the folder that the program expects to exist.
async fn make_home(
    launcher: &Launcher,
    layout: &DataLayout,
    home: &Path,
    method: AuthMethod,
) -> Result<(), AgentError> {
    let config = match method.agent() {
        AgentKind::Claude => claude::home::config_dir(home),
        AgentKind::Codex => codex::home::config_dir(home),
    };
    let script = r#"mkdir -p "$2"; chmod 0700 "$1" "$2""#;
    run_as_agent(launcher, layout, script, vec![text(home), text(&config)]).await
}

/// What a sign-in writes, relative to the home.
fn login_files(method: AuthMethod) -> &'static [&'static str] {
    match method.agent() {
        AgentKind::Claude => claude::home::LOGIN_FILES,
        AgentKind::Codex => codex::home::LOGIN_FILES,
    }
}

fn base_env(home: &Path) -> Env {
    let mut env = vec![("HOME".to_owned(), Zeroizing::new(text(home)))];
    env.extend(PASSED_ON.iter().filter_map(|name| {
        let value = std::env::var(name).ok()?;
        (!value.trim().is_empty()).then(|| ((*name).to_owned(), Zeroizing::new(value)))
    }));
    env
}

/// The variable with the key, only for a method that uses one.
fn key_env(
    method: AuthMethod,
    key: Option<&SecretBytes>,
) -> Result<Option<(String, Zeroizing<String>)>, AgentError> {
    let (Some(name), Some(key)) = (method.env_var_name(), key) else {
        return Ok(None);
    };
    let key = std::str::from_utf8(key.as_bytes()).map_err(|_| AgentError::KeyNotText)?;
    Ok(Some((name.to_owned(), Zeroizing::new(key.to_owned()))))
}

pub(crate) async fn run_as_agent(
    launcher: &Launcher,
    layout: &DataLayout,
    script: &str,
    args: Vec<String>,
) -> Result<(), AgentError> {
    let mut all = vec!["-euc".to_owned(), script.to_owned(), "sh".to_owned()];
    all.extend(args);
    let spec = LaunchSpec {
        role: Role::Agent,
        program: PathBuf::from("/bin/sh"),
        args: all,
        cwd: layout.agent_empty_dir(),
        env: Vec::new(),
        limits: ResourceLimits::own_script(),
    };
    let output = launcher
        .run_output(spec, CancellationToken::new())
        .await
        .map_err(|error| AgentError::Home(error.to_string()))?;
    if output.status.is_some_and(|status| status.success()) {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(AgentError::Home(reason))
}

fn text(path: &Path) -> String {
    path.display().to_string()
}
