//! One message outside of a chat, for the checks of the wizard and of `agent-check`.

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{AgentAdapter, AgentError, AgentEvent, Login, SessionId, Turn};

const INSTRUCTIONS: &str = "You are a connection test. Answer in one short line.";

pub struct Reply {
    pub session: Option<SessionId>,
    pub text: String,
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
                AgentEvent::Progress(data2dash_protocol::agents::TurnEvent::Text {
                    text, ..
                }) => reply.text.push_str(&text),
                AgentEvent::Progress(_) => {}
            }
        }
    };
    let (result, ()) = tokio::join!(run, collect);
    (reply, result.map(|_| ()))
}
