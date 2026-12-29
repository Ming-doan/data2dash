//! What `claude --version` and `claude auth status` print.

use data2dash_protocol::agents::AgentState;
use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::wizard::config_store::AuthMethod;

/// A plan login can end this much before the date that the program reports.
const EARLY_END: time::Duration = time::Duration::days(3);

/// Three numbers, as in `2.1.355 (Claude Code)`.
pub fn parse_version(output: &str) -> Option<[u32; 3]> {
    let word = output.split_whitespace().next()?;
    let numbers = word.split_once('-').map_or(word, |(numbers, _)| numbers);
    let mut parts = numbers.split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// Only the fields that we read. The program also prints names of the account.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    pub logged_in: bool,
    #[serde(default)]
    pub auth_method: String,
    #[serde(default)]
    pub api_key_source: Option<String>,
    #[serde(default)]
    pub login_expires_at: Option<String>,
}

impl AuthStatus {
    /// Whether the program uses the sign-in of `method`.
    pub fn state(&self, method: AuthMethod) -> AgentState {
        let key = self.api_key_source.as_deref() == Some("ANTHROPIC_API_KEY");
        let plan = self.auth_method == "claude.ai";
        let matches = match method {
            AuthMethod::ClaudePlan => plan && !key,
            AuthMethod::AnthropicConsole => !plan && !key,
            AuthMethod::AnthropicApiKey => self.auth_method == "api_key" && key,
            _ => return AgentState::NotSupported,
        };
        match (self.logged_in, matches) {
            (false, _) => AgentState::NotLoggedIn,
            (true, false) => AgentState::OtherLogin,
            (true, true) => AgentState::Ready,
        }
    }

    /// The earliest time at which a plan login can end, in RFC 3339.
    pub fn login_ends_at(&self, method: AuthMethod) -> Option<String> {
        if method != AuthMethod::ClaudePlan {
            return None;
        }
        let latest = OffsetDateTime::parse(self.login_expires_at.as_deref()?, &Rfc3339).ok()?;
        latest.checked_sub(EARLY_END)?.format(&Rfc3339).ok()
    }

    /// What was reported, without any name of the account.
    pub fn summary(&self) -> String {
        format!(
            "authMethod={}, apiKeySource={}",
            self.auth_method,
            self.api_key_source.as_deref().unwrap_or("none")
        )
    }
}

#[cfg(test)]
mod tests;
