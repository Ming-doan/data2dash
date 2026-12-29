//! Non-secret AI configuration persistence and encrypted API key storage helpers.

use std::{
    fmt,
    fs::{self, OpenOptions, Permissions},
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    layout::DataLayout,
    secrets::{SecretBytes, SecretError, SecretStore},
};

const CONFIG_FILE_NAME: &str = "ai-config.json";
const SECRET_SCOPE: &str = "ai";

pub const ANTHROPIC_KEY_ID: &str = "anthropic_api_key";
pub const OPENAI_KEY_ID: &str = "openai_api_key";
pub const CODEX_PROVIDER_KEY_ID: &str = "codex_provider_api_key";
pub const AZURE_OPENAI_KEY_ID: &str = "azure_openai_api_key";

/// Supported AI CLI programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    Claude,
    Codex,
}

impl AgentKind {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            _ => Err(format!("unknown agent {value:?}; expected claude or codex")),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

impl AgentKind {
    /// The method of a setup without questions, unless another one is named.
    #[must_use]
    pub const fn key_method(self) -> AuthMethod {
        match self {
            Self::Claude => AuthMethod::AnthropicApiKey,
            Self::Codex => AuthMethod::OpenAiApiKey,
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Supported sign-in methods. The names in files are the ones of [`AuthMethod::as_str`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMethod {
    #[serde(rename = "claude-plan")]
    ClaudePlan,
    #[serde(rename = "anthropic-console")]
    AnthropicConsole,
    #[serde(rename = "anthropic-api-key")]
    AnthropicApiKey,
    #[serde(rename = "openai-api-key")]
    OpenAiApiKey,
    #[serde(rename = "chatgpt-device")]
    ChatGptDevice,
    #[serde(rename = "custom-provider")]
    CustomProvider,
    #[serde(rename = "azure-openai")]
    AzureOpenAi,
}

impl AuthMethod {
    pub const ALL: [Self; 7] = [
        Self::ClaudePlan,
        Self::AnthropicConsole,
        Self::AnthropicApiKey,
        Self::OpenAiApiKey,
        Self::ChatGptDevice,
        Self::CustomProvider,
        Self::AzureOpenAi,
    ];

    #[must_use]
    pub const fn agent(self) -> AgentKind {
        match self {
            Self::ClaudePlan | Self::AnthropicConsole | Self::AnthropicApiKey => AgentKind::Claude,
            Self::OpenAiApiKey | Self::ChatGptDevice | Self::CustomProvider | Self::AzureOpenAi => {
                AgentKind::Codex
            }
        }
    }

    /// The method that the vendor's login command uses with these options. Without an option that
    /// names it, a plan or Console login stays what it was. An API key never does, because the
    /// login command does not sign in with one.
    #[must_use]
    pub fn from_vendor_args(agent: AgentKind, args: &[String], existing: Option<Self>) -> Self {
        let has = |option: &str| args.iter().any(|arg| arg == option);
        match agent {
            AgentKind::Codex => Self::ChatGptDevice,
            AgentKind::Claude if has("--console") => Self::AnthropicConsole,
            AgentKind::Claude if has("--claudeai") || has("--sso") => Self::ClaudePlan,
            AgentKind::Claude if existing == Some(Self::AnthropicConsole) => Self::AnthropicConsole,
            AgentKind::Claude => Self::ClaudePlan,
        }
    }

    pub fn parse_for_agent(agent: AgentKind, value: &str) -> Result<Self, String> {
        let normalized = value.trim().to_ascii_lowercase();
        match (agent, normalized.as_str()) {
            (AgentKind::Claude, "claude-plan" | "plan" | "claudeai") => Ok(Self::ClaudePlan),
            (AgentKind::Claude, "anthropic-console" | "console") => Ok(Self::AnthropicConsole),
            (AgentKind::Claude, "api-key" | "anthropic-api-key") => Ok(Self::AnthropicApiKey),
            (AgentKind::Codex, "api-key" | "openai-api-key") => Ok(Self::OpenAiApiKey),
            (AgentKind::Codex, "chatgpt-device" | "device" | "device-auth" | "chatgpt-plan") => {
                Ok(Self::ChatGptDevice)
            }
            (AgentKind::Codex, "custom-provider" | "custom" | "another-provider") => {
                Ok(Self::CustomProvider)
            }
            (AgentKind::Codex, "azure-openai" | "azure") => Ok(Self::AzureOpenAi),
            _ => Err(format!(
                "sign-in method {value:?} is not valid for {}",
                agent.label()
            )),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudePlan => "claude-plan",
            Self::AnthropicConsole => "anthropic-console",
            Self::AnthropicApiKey => "anthropic-api-key",
            Self::OpenAiApiKey => "openai-api-key",
            Self::ChatGptDevice => "chatgpt-device",
            Self::CustomProvider => "custom-provider",
            Self::AzureOpenAi => "azure-openai",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudePlan => "Claude plan",
            Self::AnthropicConsole => "Anthropic Console account",
            Self::AnthropicApiKey => "Anthropic API key",
            Self::OpenAiApiKey => "OpenAI API key",
            Self::ChatGptDevice => "ChatGPT plan with a device code",
            Self::CustomProvider => "Another provider (OpenAI Responses API)",
            Self::AzureOpenAi => "Azure OpenAI",
        }
    }

    #[must_use]
    pub const fn needs_api_key(self) -> bool {
        matches!(
            self,
            Self::AnthropicApiKey | Self::OpenAiApiKey | Self::CustomProvider | Self::AzureOpenAi
        )
    }

    #[must_use]
    pub const fn is_interactive_only(self) -> bool {
        !self.needs_api_key()
    }

    /// The option of the vendor's login command for this method.
    #[must_use]
    pub const fn login_args(self) -> Option<&'static str> {
        match self {
            Self::ClaudePlan => Some("--claudeai"),
            Self::AnthropicConsole => Some("--console"),
            Self::ChatGptDevice => Some("--device-auth"),
            _ => None,
        }
    }

    #[must_use]
    pub const fn key_label(self) -> &'static str {
        match self {
            Self::AzureOpenAi => "API key of the Azure resource",
            Self::CustomProvider => "API key of the provider",
            other => other.label(),
        }
    }

    /// The two methods with an address and a model name.
    #[must_use]
    pub const fn has_provider(self) -> bool {
        matches!(self, Self::CustomProvider | Self::AzureOpenAi)
    }

    #[must_use]
    pub const fn secret_id(self) -> Option<&'static str> {
        match self {
            Self::AnthropicApiKey => Some(ANTHROPIC_KEY_ID),
            Self::OpenAiApiKey => Some(OPENAI_KEY_ID),
            Self::CustomProvider => Some(CODEX_PROVIDER_KEY_ID),
            Self::AzureOpenAi => Some(AZURE_OPENAI_KEY_ID),
            Self::ClaudePlan | Self::AnthropicConsole | Self::ChatGptDevice => None,
        }
    }

    #[must_use]
    pub const fn env_var_name(self) -> Option<&'static str> {
        match self {
            Self::AnthropicApiKey => Some("ANTHROPIC_API_KEY"),
            Self::OpenAiApiKey => Some("OPENAI_API_KEY"),
            Self::CustomProvider => Some("CODEX_PROVIDER_API_KEY"),
            Self::AzureOpenAi => Some("AZURE_OPENAI_API_KEY"),
            Self::ClaudePlan | Self::AnthropicConsole | Self::ChatGptDevice => None,
        }
    }
}

/// Non-secret AI configuration saved in `$D2D_DATA_DIR/state/ai-config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConfig {
    pub agent: AgentKind,
    pub auth_method: AuthMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl AiConfig {
    #[must_use]
    pub const fn without_provider(method: AuthMethod) -> Self {
        Self {
            agent: method.agent(),
            auth_method: method,
            provider_url: None,
            model: None,
        }
    }

    pub fn load(layout: &DataLayout) -> Result<Option<Self>, String> {
        let path = layout.state_dir().join(CONFIG_FILE_NAME);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|err| format!("invalid {}: {err}", path.display()))
    }

    pub fn save(&self, layout: &DataLayout) -> Result<(), String> {
        let state_dir = layout.state_dir();
        if !state_dir.exists() {
            fs::create_dir_all(&state_dir)
                .map_err(|err| format!("cannot create {}: {err}", state_dir.display()))?;
        }
        let path = state_dir.join(CONFIG_FILE_NAME);
        let tmp = state_dir.join(format!(".{CONFIG_FILE_NAME}.tmp"));
        let bytes = serde_json::to_vec_pretty(self).expect("AiConfig serializes");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
        fs::set_permissions(&tmp, Permissions::from_mode(0o600))
            .map_err(|err| format!("cannot chmod {}: {err}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|err| format!("cannot save {}: {err}", path.display()))?;
        Ok(())
    }
}

/// Stores an API key in the encrypted [`SecretStore`] without touching logs or environment.
pub fn store_api_key(
    secrets_dir: &Path,
    method: AuthMethod,
    key: &Zeroizing<String>,
) -> Result<(), SecretError> {
    let Some(secret_id) = method.secret_id() else {
        return Ok(());
    };
    let store = SecretStore::open(secrets_dir)?;
    store.put(SECRET_SCOPE, secret_id, key.as_bytes())
}

/// Reads the stored API key for `method` from [`SecretStore`], if any.
pub fn load_api_key(
    secrets_dir: &Path,
    method: AuthMethod,
) -> Result<Option<SecretBytes>, SecretError> {
    let Some(secret_id) = method.secret_id() else {
        return Ok(None);
    };
    let store = SecretStore::open(secrets_dir)?;
    store.get(SECRET_SCOPE, secret_id)
}
