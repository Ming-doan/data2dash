//! Address validation and configuration rendering for custom OpenAI Responses API providers
//! and Azure OpenAI v1 endpoints (see issue #50).

use std::fmt::Write;

use url::{Host, Url};

use super::config_store::{AiConfig, AuthMethod};

const AZURE_HINT: &str = "Use https://<resource>.openai.azure.com/openai/v1 or \
    https://<resource>.services.ai.azure.com/openai/v1 (without api-version or /deployments/).";

/// Validates and normalizes an Azure OpenAI resource address to its `/openai/v1` base URL.
///
/// Bare resource addresses (`https://<resource>.openai.azure.com` or
/// `https://<resource>.services.ai.azure.com`) get `/openai/v1` appended. Legacy addresses
/// containing `api-version` or `/deployments/` are refused with guidance.
pub fn normalize_azure_v1_url(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(format!("Azure OpenAI address is required. {AZURE_HINT}"));
    }
    let mut url = Url::parse(trimmed)
        .map_err(|_| format!("Azure OpenAI address is invalid. {AZURE_HINT}"))?;
    if url.scheme() != "https" {
        return Err(format!(
            "Azure OpenAI address must start with https://. {AZURE_HINT}"
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Azure OpenAI address must not contain credentials.".to_owned());
    }
    if let Some(query) = url.query() {
        if query.to_ascii_lowercase().contains("api-version") {
            return Err(format!(
                "Azure OpenAI v1 does not use an api-version query parameter. {AZURE_HINT}"
            ));
        }
        return Err(format!(
            "Azure OpenAI v1 address must not include a query string. {AZURE_HINT}"
        ));
    }
    if url.fragment().is_some() {
        return Err(format!(
            "Azure OpenAI address must not include a fragment. {AZURE_HINT}"
        ));
    }

    let Some(host) = url.host_str() else {
        return Err(format!("Azure OpenAI address has no host. {AZURE_HINT}"));
    };
    let host_lower = host.to_ascii_lowercase();
    let is_azure_host = is_azure_resource_host(&host_lower, ".openai.azure.com")
        || is_azure_resource_host(&host_lower, ".services.ai.azure.com");
    if !is_azure_host {
        return Err(format!(
            "Azure OpenAI host must end with .openai.azure.com or .services.ai.azure.com. \
             For other OpenAI Responses API servers, choose \"Another provider\". {AZURE_HINT}"
        ));
    }

    let path_lower = url.path().to_ascii_lowercase();
    if path_lower.contains("/deployments/") || path_lower.ends_with("/deployments") {
        return Err(format!(
            "Legacy /deployments/ paths are not supported by Codex. {AZURE_HINT}"
        ));
    }

    let normalized_path = url.path().trim_end_matches('/');
    match normalized_path {
        "" | "/openai" | "/openai/v1" => url.set_path("/openai/v1"),
        _ => {
            return Err(format!(
                "Unexpected path in Azure OpenAI address. {AZURE_HINT}"
            ));
        }
    }

    Ok(url.to_string())
}

fn is_azure_resource_host(host: &str, suffix: &str) -> bool {
    let Some(prefix) = host.strip_suffix(suffix) else {
        return false;
    };
    !prefix.is_empty() && !prefix.contains('.')
}

/// Validates a custom OpenAI Responses API provider base URL.
pub fn normalize_custom_provider_url(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Provider address is required.".to_owned());
    }
    let url = Url::parse(trimmed).map_err(|_| "Provider address is not a valid URL.".to_owned())?;
    let is_local = match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err("Provider address has no host.".to_owned()),
    };
    match url.scheme() {
        "https" => {}
        "http" if is_local => {}
        _ => return Err(
            "Provider address must start with https:// (http:// is only allowed for localhost)."
                .to_owned(),
        ),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Provider address must not contain embedded credentials.".to_owned());
    }
    if url.fragment().is_some() {
        return Err("Provider address must not include a URL fragment.".to_owned());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Validates a model or Azure deployment name (no control characters).
pub fn validate_model_name(input: &str, label: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} is required."));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(format!("{label} must not contain control characters."));
    }
    Ok(trimmed.to_owned())
}

/// The `config.toml` of Codex for a method with its own address, or `None` for the others.
///
/// The key is never in it. Codex reads it from the variable that `env_key` names.
pub fn render_codex_config(login: &AiConfig) -> Result<Option<String>, String> {
    // Codex recognises Azure by this name, on both forms of the address.
    let (id, name) = match login.auth_method {
        AuthMethod::AzureOpenAi => ("azure", "Azure"),
        AuthMethod::CustomProvider => ("custom", "Custom"),
        _ => return Ok(None),
    };
    let (Some(url), Some(model), Some(variable)) = (
        &login.provider_url,
        &login.model,
        login.auth_method.env_var_name(),
    ) else {
        return Err("this sign-in method needs an address and a model name".to_owned());
    };
    let mut out = String::new();
    let _ = writeln!(out, "model = {}", toml_string(model));
    let _ = writeln!(out, "model_provider = {}", toml_string(id));
    let _ = writeln!(out);
    let _ = writeln!(out, "[model_providers.{id}]");
    let _ = writeln!(out, "name = {}", toml_string(name));
    let _ = writeln!(out, "base_url = {}", toml_string(url));
    let _ = writeln!(out, "env_key = {}", toml_string(variable));
    let _ = writeln!(out, "wire_api = \"responses\"");
    Ok(Some(out))
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).expect("strings serialize as quoted literals")
}
