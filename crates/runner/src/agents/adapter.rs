//! What each AI program has to do for the runner. `docs/agents.md` describes the contract.

use std::path::PathBuf;

use data2dash_protocol::agents::{AgentStatus, TurnDone, TurnEvent};
use futures_util::future::BoxFuture;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::AgentError;
use crate::{secrets::SecretBytes, wizard::config_store::AuthMethod};

/// The sign-in that a call uses.
pub struct Login {
    pub method: AuthMethod,
    /// The folder of this sign-in. See [`super::login_home`].
    pub home: PathBuf,
    pub key: Option<SecretBytes>,
    pub provider_url: Option<String>,
    pub model: Option<String>,
}

impl Login {
    /// Enough to find the files of a sign-in. It cannot ask the AI service anything.
    #[must_use]
    pub fn without_key(method: AuthMethod, home: PathBuf) -> Self {
        Self {
            method,
            home,
            key: None,
            provider_url: None,
            model: None,
        }
    }
}

/// The program's own ID of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionId(pub String);

/// One message of a chat.
pub struct Turn {
    pub login: Login,
    /// `None` starts a new session.
    pub session: Option<SessionId>,
    pub text: String,
    pub instructions: String,
    pub tools: Option<ToolServer>,
}

/// The only tools that the program may have.
pub struct ToolServer {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Variables of the server. Their values never appear in the process list.
    pub env: Vec<(String, Zeroizing<String>)>,
    /// The plain names of the tools.
    pub tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// The tools of the program are proven to be the ones of the turn.
    Ready {
        session: SessionId,
        version: String,
        model: Option<String>,
    },
    Progress(TurnEvent),
}

pub trait AgentAdapter: Send + Sync + 'static {
    /// Which program and login there is. Starts no model turn.
    fn check<'a>(&'a self, login: &'a Login) -> BoxFuture<'a, Result<AgentStatus, AgentError>>;

    /// Runs one message to its end. Contract:
    /// - sends `Ready` first, and only after the tool list was proven equal to `turn.tools`;
    /// - when `stop` is cancelled, returns only after the whole process group is gone;
    /// - dropping the future kills the group too.
    fn run(
        &self,
        turn: Turn,
        events: mpsc::Sender<AgentEvent>,
        stop: CancellationToken,
    ) -> BoxFuture<'_, Result<TurnDone, AgentError>>;

    /// Forgets a session. An unknown one is fine.
    fn delete_session<'a>(
        &'a self,
        login: &'a Login,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<(), AgentError>>;
}
