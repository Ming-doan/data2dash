//! One message outside of a chat, for the checks of the wizard and of `agent-check`.

use std::time::Duration;

use data2dash_protocol::agents::{AgentState, AgentStatus, TurnEvent};
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

use super::{AgentAdapter, AgentError, AgentEvent, Login, SessionId, Turn, claude::ClaudeAdapter};

const LIMIT: Duration = Duration::from_secs(120);
const INSTRUCTIONS: &str = "You are a connection test. Answer in one short line.";

pub struct Reply {
    pub session: Option<SessionId>,
    pub text: String,
}

/// The status of the program, or why it cannot answer with this sign-in.
pub async fn signed_in(adapter: &ClaudeAdapter, login: &Login) -> Result<AgentStatus, String> {
    let cannot = |error: AgentError| format!("cannot check the program: {error}");
    let status = adapter.check(login).await.map_err(cannot)?;
    let version = status.version.as_deref().unwrap_or("unknown");
    let minimum = status.minimum_version.as_deref().unwrap_or("unknown");
    Err(match status.state {
        AgentState::Ready => return Ok(status),
        AgentState::NotInstalled => "the program is not installed".to_owned(),
        AgentState::Outdated => {
            format!("the program has the version {version}, and {minimum} or newer is needed")
        }
        AgentState::NotLoggedIn => "the program is not signed in".to_owned(),
        AgentState::OtherLogin => {
            let reported = adapter.auth_status(login).await.map_err(cannot)?;
            format!("the program uses another sign-in ({})", reported.summary())
        }
        _ => "the program cannot use this sign-in".to_owned(),
    })
}

/// Sends `text` without any tool and collects the answer. The caller removes the session.
pub async fn ask(
    adapter: &dyn AgentAdapter,
    login: Login,
    session: Option<SessionId>,
    text: &str,
) -> (Reply, Result<(), AgentError>) {
    let turn = Turn {
        login,
        session,
        text: text.to_owned(),
        instructions: INSTRUCTIONS.to_owned(),
        tools: None,
    };
    let mut reply = Reply {
        session: None,
        text: String::new(),
    };
    let (sender, mut events) = mpsc::channel(16);
    let run = adapter.run(turn, sender, CancellationToken::new());
    let collect = async {
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::Ready { session, .. } => reply.session = Some(session),
                AgentEvent::Progress(TurnEvent::Text { text, .. }) => reply.text.push_str(&text),
                AgentEvent::Progress(_) => {}
            }
        }
    };
    let both = async { tokio::join!(run, collect).0 };
    let result = timeout(LIMIT, both)
        .await
        .unwrap_or(Err(AgentError::TimeLimit));
    (reply, result.map(|_| ()))
}
