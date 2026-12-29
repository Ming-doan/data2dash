use data2dash_protocol::Failure;
use serde_json::json;

/// Why something with the AI program failed. The texts hold no secrets and nothing of a chat.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
    #[error("the API key contains characters that no key has")]
    KeyNotText,
    #[error("cannot prepare the folder of the sign-in: {0}")]
    Home(String),
    #[error("no AI program is set up")]
    NotSetUp,
    #[error("the AI program is not installed")]
    NotInstalled,
    #[error("the AI program has the version {found}, and {minimum} or newer is needed")]
    Outdated {
        found: String,
        minimum: &'static str,
    },
    #[error("the AI program is not signed in")]
    NotLoggedIn,
    #[error("the AI program is signed in in another way than the chosen one ({0})")]
    OtherLogin(String),
    #[error("the AI vendor does not allow this account")]
    AccountRefused,
    #[error("the usage limit of the AI account is reached")]
    UsageLimit {
        /// RFC 3339.
        resets_at: Option<String>,
    },
    #[error("the AI account has no credit")]
    NoCredit,
    #[error("the model is not available to this account")]
    ModelUnavailable,
    #[error("the AI service failed")]
    ProviderError,
    #[error("the AI program has a tool that it must not have")]
    ToolsNotAllowed,
    #[error("the AI program did not get our tools")]
    ToolsMissing,
    #[error("the earlier session of this chat cannot continue")]
    SessionLost,
    #[error("the answer took too long")]
    TimeLimit,
    #[error("the answer used too many tools")]
    ToolLimit,
    #[error("too many answers are being written")]
    Busy,
    #[error("this chat has an answer in progress")]
    ChatBusy,
    #[error("the runner cannot use this AI program yet")]
    NotSupported,
    #[error("the turn was cancelled")]
    Cancelled,
    #[error("the chat belongs to another project")]
    OtherProject,
    #[error("the AI program failed: {0}")]
    Failed(String),
}

impl AgentError {
    /// The code of the protocol. The app shows the text for it.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::KeyNotText | Self::Home(_) | Self::Failed(_) => "agent_failed",
            Self::NotSetUp => "agent_not_set_up",
            Self::NotInstalled => "agent_not_installed",
            Self::Outdated { .. } => "agent_outdated",
            Self::NotLoggedIn => "agent_not_logged_in",
            Self::OtherLogin(_) => "agent_other_login",
            Self::AccountRefused => "agent_account_refused",
            Self::UsageLimit { .. } => "agent_usage_limit",
            Self::NoCredit => "agent_no_credit",
            Self::ModelUnavailable => "agent_model_unavailable",
            Self::ProviderError => "agent_provider_error",
            Self::ToolsNotAllowed => "agent_tools_not_allowed",
            Self::ToolsMissing => "agent_tools_missing",
            Self::SessionLost => "agent_session_lost",
            Self::TimeLimit => "agent_time_limit",
            Self::ToolLimit => "agent_tool_limit",
            Self::Busy => "agent_busy",
            Self::ChatBusy => "agent_chat_busy",
            Self::NotSupported => "agent_not_supported",
            Self::Cancelled => Failure::CANCELLED,
            Self::OtherProject => Failure::INVALID_REQUEST,
        }
    }
}

impl From<AgentError> for Failure {
    fn from(error: AgentError) -> Self {
        let failure = Self::new(error.code(), error.to_string());
        match error {
            AgentError::Outdated { found, minimum } => {
                failure.with_details(json!({ "found": found, "minimum": minimum }))
            }
            AgentError::UsageLimit {
                resets_at: Some(resets_at),
            } => failure.with_details(json!({ "resets_at": resets_at })),
            _ => failure,
        }
    }
}
