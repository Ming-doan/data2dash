//! Requests about the AI program of a runner: its status, one chat message, and the session of a
//! chat. The session ID of the AI program never leaves the runner.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::request::{Never, Request};

/// Which AI program and login the runner has. It starts no model turn.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct GetAgentStatus {}

impl Request for GetAgentStatus {
    const KIND: &'static str = "agents.status";
    type Event = Never;
    type Answer = AgentStatus;

    fn idempotency_key(&self) -> Option<Uuid> {
        None
    }
}

/// Runs one message of a chat. Cancelling it stops the AI program.
///
/// A failed turn has one of these codes: `agent_not_set_up`, `agent_not_installed`,
/// `agent_outdated` (details `found`, `minimum`), `agent_not_logged_in`, `agent_other_login`,
/// `agent_account_refused`, `agent_usage_limit` (details `resets_at` when known),
/// `agent_no_credit`, `agent_model_unavailable`, `agent_provider_error`,
/// `agent_tools_not_allowed`, `agent_tools_missing`, `agent_session_lost`, `agent_time_limit`,
/// `agent_tool_limit`, `agent_busy`, `agent_chat_busy`, `agent_not_supported`, `agent_failed`.
#[derive(Serialize, Deserialize)]
pub struct RunTurn {
    pub turn_id: Uuid,
    pub chat_id: Uuid,
    pub project_id: Uuid,
    pub text: String,
}

impl Request for RunTurn {
    const KIND: &'static str = "agents.turn";
    type Event = TurnEvent;
    type Answer = TurnDone;

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.turn_id)
    }
}

/// Forgets the session of a chat. An unknown chat is fine.
#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteSession {
    /// New for each delete, and the same when it is tried again. A chat can be used again after
    /// a delete, so its own ID would not do.
    pub idempotency_key: Uuid,
    pub chat_id: Uuid,
}

impl Request for DeleteSession {
    const KIND: &'static str = "agents.delete_session";
    type Event = Never;
    type Answer = ();

    fn idempotency_key(&self) -> Option<Uuid> {
        Some(self.idempotency_key)
    }
}

/// What happens while a turn runs. Tool results are not here: the tool server has them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    /// Other turns take all places. It runs when one of them ends.
    Waiting,
    /// The program has no other tools than ours.
    Started {
        model: Option<String>,
    },
    /// A piece to append to this block of the answer.
    Text {
        block: u32,
        text: String,
    },
    /// The program replaced this block.
    TextRemoved {
        block: u32,
    },
    ToolStarted {
        call_id: String,
        tool: String,
        /// Empty when it is too large for an event.
        input: Option<Value>,
    },
    ToolFinished {
        call_id: String,
        ok: bool,
    },
    /// The AI service did not answer. The program tries again after this time.
    Retrying {
        after_ms: u64,
    },
    /// From a newer runner.
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnDone {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// It names no account: no email, organisation or plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatus {
    /// `claude` or `codex`. Empty when nothing is set up.
    pub agent: String,
    pub state: AgentState,
    pub version: Option<String>,
    pub minimum_version: Option<String>,
    /// The name of the sign-in method, such as `claude-plan`.
    pub login_method: Option<String>,
    /// RFC 3339. The earliest time at which the login can end.
    pub login_ends_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Ready,
    NotSetUp,
    NotInstalled,
    Outdated,
    NotLoggedIn,
    /// The program is signed in another way than the chosen one.
    OtherLogin,
    NotSupported,
    /// From a newer runner.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_unknown_event_is_other() {
        let event: TurnEvent =
            serde_json::from_value(json!({ "type": "thinking", "text": "x" })).unwrap();
        assert_eq!(event, TurnEvent::Other);
    }

    #[test]
    fn an_unknown_state_is_unknown() {
        let state: AgentState = serde_json::from_value(json!("sleeping")).unwrap();
        assert_eq!(state, AgentState::Unknown);
    }

    #[test]
    fn a_status_has_no_field_for_an_account_name() {
        let status = AgentStatus {
            agent: "claude".to_owned(),
            state: AgentState::Ready,
            version: Some("2.1.355".to_owned()),
            minimum_version: Some("2.1.355".to_owned()),
            login_method: Some("claude-plan".to_owned()),
            login_ends_at: Some("2027-01-20T00:00:00Z".to_owned()),
        };

        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!({
                "agent": "claude",
                "state": "ready",
                "version": "2.1.355",
                "minimum_version": "2.1.355",
                "login_method": "claude-plan",
                "login_ends_at": "2027-01-20T00:00:00Z",
            })
        );
    }
}
