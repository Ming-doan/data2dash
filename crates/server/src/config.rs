use std::{num::NonZeroUsize, path::PathBuf, thread::available_parallelism};

use ipnet::IpNet;
use url::Url;

use crate::{
    features::accounts::{OauthClients, Signup},
    mail::MailConfig,
};

const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:8081";
const DEFAULT_APP_SOCKETS_MAX: usize = 1000;
/// Room for an office behind one address, where each person has several tabs open.
const DEFAULT_APP_SOCKETS_MAX_PER_ADDRESS: usize = 100;
const DEFAULT_RUNNER_SOCKETS_MAX: usize = 1000;
const DEFAULT_RUNNER_SOCKETS_MAX_PER_ADDRESS: usize = 20;
const DEFAULT_APP_SOCKETS_MAX_PER_ACCOUNT: usize = 20;
/// Each hash takes 19 MiB, and a few cores are enough for many logins a second.
const DEFAULT_PASSWORD_HASHES_MAX: usize = 4;
const DEFAULT_PROJECT_MEMBERS_MAX: usize = 25;

/// Settings from the environment. No `Debug`, because the database URL holds a password.
#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    /// The origin of `D2D_PUBLIC_URL`, as browsers send it in the `Origin` header.
    pub public_origin: String,
    pub listen_addr: String,
    /// Peers whose `X-Forwarded-For` header is believed.
    pub trusted_proxies: Vec<IpNet>,
    /// The built web app. Without it the server serves only the API.
    pub web_dir: Option<PathBuf>,
    /// Open `/ws/app` websockets, in total, from one visitor address and of one account.
    pub app_sockets_max: usize,
    pub app_sockets_max_per_address: usize,
    /// Open `/ws/runner` websockets, in total and from one address.
    pub runner_sockets_max: usize,
    pub runner_sockets_max_per_address: usize,
    pub app_sockets_max_per_account: usize,
    /// Passwords that are hashed at the same time.
    pub password_hashes_max: usize,
    /// Maximum members allowed in one project, including its owner.
    pub project_members_max: usize,
    /// The image that `/install.sh` and `/install.ps1` start. The release build of the server
    /// image sets it to the runner of the same commit.
    pub runner_image: Option<String>,
    /// Base URL where native `.deb`/`.rpm` packages and `SHA256SUMS` are published.
    pub runner_packages_url: Option<String>,
    /// Version of the native runner packages (without leading `v`).
    pub runner_version: Option<String>,
    pub mail: MailConfig,
    pub signup: Signup,
    /// The apps at Google and GitHub for login.
    pub oauth: OauthClients,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is required")]
    Missing(&'static str),
    #[error("{0} is not valid: {1}")]
    Invalid(&'static str, String),
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::read(|name| std::env::var(name).ok())
    }

    pub fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let optional = |name| variable(name).filter(|value| !value.trim().is_empty());
        let required = |name| optional(name).ok_or(ConfigError::Missing(name));
        let limit = |name, default| optional(name).map_or(Ok(default), |value| count(name, &value));

        Ok(Self {
            database_url: required("D2D_DATABASE_URL")?,
            public_origin: origin(&required("D2D_PUBLIC_URL")?)?,
            listen_addr: optional("D2D_LISTEN_ADDR").unwrap_or_else(|| DEFAULT_LISTEN_ADDR.into()),
            trusted_proxies: networks(&optional("D2D_TRUSTED_PROXIES").unwrap_or_default())?,
            web_dir: optional("D2D_WEB_DIR").map(PathBuf::from),
            app_sockets_max: limit("D2D_APP_SOCKETS_MAX", DEFAULT_APP_SOCKETS_MAX)?,
            app_sockets_max_per_address: limit(
                "D2D_APP_SOCKETS_MAX_PER_ADDRESS",
                DEFAULT_APP_SOCKETS_MAX_PER_ADDRESS,
            )?,
            runner_sockets_max: limit("D2D_RUNNER_SOCKETS_MAX", DEFAULT_RUNNER_SOCKETS_MAX)?,
            runner_sockets_max_per_address: limit(
                "D2D_RUNNER_SOCKETS_MAX_PER_ADDRESS",
                DEFAULT_RUNNER_SOCKETS_MAX_PER_ADDRESS,
            )?,
            app_sockets_max_per_account: limit(
                "D2D_APP_SOCKETS_MAX_PER_ACCOUNT",
                DEFAULT_APP_SOCKETS_MAX_PER_ACCOUNT,
            )?,
            password_hashes_max: limit("D2D_PASSWORD_HASHES_MAX", default_password_hashes())?,
            project_members_max: limit("D2D_PROJECT_MEMBERS_MAX", DEFAULT_PROJECT_MEMBERS_MAX)?,
            runner_image: optional("D2D_RUNNER_IMAGE").map(image_name).transpose()?,
            runner_packages_url: optional("D2D_RUNNER_PACKAGES_URL")
                .map(packages_url)
                .transpose()?,
            runner_version: optional("D2D_RUNNER_VERSION")
                .map(runner_version)
                .transpose()?,
            mail: MailConfig::read(optional)?,
            signup: Signup::read(optional)?,
            oauth: OauthClients::read(optional)?,
        })
    }

    pub fn is_https(&self) -> bool {
        self.public_origin.starts_with("https://")
    }
}

fn default_password_hashes() -> usize {
    let cores = available_parallelism().map_or(1, usize::from);
    cores.min(DEFAULT_PASSWORD_HASHES_MAX)
}

fn origin(public_url: &str) -> Result<String, ConfigError> {
    let invalid = |reason: &str| ConfigError::Invalid("D2D_PUBLIC_URL", reason.into());
    let url = Url::parse(public_url).map_err(|error| invalid(&error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("it must start with http:// or https://"));
    }
    Ok(url.origin().ascii_serialization())
}

fn count(name: &'static str, value: &str) -> Result<usize, ConfigError> {
    value
        .trim()
        .parse::<NonZeroUsize>()
        .map(NonZeroUsize::get)
        .map_err(|_| ConfigError::Invalid(name, "it must be a whole number above 0".into()))
}

/// A comma-separated list of address ranges, such as `192.0.2.0/24`, or single addresses.
fn networks(list: &str) -> Result<Vec<IpNet>, ConfigError> {
    list.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .parse::<IpNet>()
                .or_else(|_| entry.parse::<std::net::IpAddr>().map(IpNet::from))
                .map_err(|_| {
                    ConfigError::Invalid(
                        "D2D_TRUSTED_PROXIES",
                        format!("{entry:?} is not an address or a range"),
                    )
                })
        })
        .collect()
}

/// The scripts contain the name, so it has only the characters of an image name.
fn image_name(name: String) -> Result<String, ConfigError> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._-/:@".contains(&byte);
    if name.bytes().all(allowed) && name.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(name);
    }
    let reason = format!("{name:?} is not the name of an image");
    Err(ConfigError::Invalid("D2D_RUNNER_IMAGE", reason))
}

fn packages_url(raw: String) -> Result<String, ConfigError> {
    let invalid = |reason: &str| ConfigError::Invalid("D2D_RUNNER_PACKAGES_URL", reason.into());
    if raw.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | ';' | '&' | '|' | '`' | '$' | '(' | ')' | '<' | '>' | '\\'
            )
    }) {
        return Err(invalid("it contains unsafe characters"));
    }
    let url = Url::parse(&raw).map_err(|error| invalid(&error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("it must start with http:// or https://"));
    }
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "it must be an HTTP(S) URL without credentials, query, or fragment",
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn runner_version(raw: String) -> Result<String, ConfigError> {
    let invalid = |reason: &str| ConfigError::Invalid("D2D_RUNNER_VERSION", reason.into());
    let trimmed = raw.trim();
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (trimmed, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid("expected semver X.Y.Z or X.Y.Z-prerelease"));
    }
    if let Some(pre) = pre
        && (pre.is_empty()
            || pre.starts_with('.')
            || pre.ends_with('.')
            || !pre
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')))
    {
        return Err(invalid("invalid prerelease suffix"));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(variables: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::read(|name| {
            variables
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
    }

    const REQUIRED: [(&str, &str); 4] = [
        ("D2D_DATABASE_URL", "postgres://db.example.com/data2dash"),
        ("D2D_PUBLIC_URL", "https://data.example.com/"),
        ("D2D_SMTP_HOST", "mail.example.com"),
        ("D2D_SMTP_FROM", "Data2Dash <no-reply@example.com>"),
    ];

    #[test]
    fn required_values_are_enough() {
        let config = read(&REQUIRED).ok().unwrap();

        assert_eq!(config.public_origin, "https://data.example.com");
        assert_eq!(config.listen_addr, DEFAULT_LISTEN_ADDR);
        assert!(config.is_https());
        assert!(config.trusted_proxies.is_empty());
        assert!(config.web_dir.is_none());
        assert_eq!(config.app_sockets_max, 1000);
        assert_eq!(config.app_sockets_max_per_address, 100);
        assert_eq!(config.app_sockets_max_per_account, 20);
        assert!((1..=4).contains(&config.password_hashes_max));
        assert_eq!(config.project_members_max, 25);
        assert_eq!(config.mail.port, 587);
        assert!(!config.signup.allows("ada@example.com"));
        assert!(config.runner_image.is_none());
        assert!(config.runner_packages_url.is_none());
        assert!(config.runner_version.is_none());
    }

    #[test]
    fn a_closed_signup_allows_the_listed_addresses() {
        let mut variables = REQUIRED.to_vec();
        variables.push((
            "D2D_SIGNUP_ALLOWED_EMAILS",
            "Ada@example.com, eve@example.com,",
        ));
        let closed = read(&variables).ok().unwrap().signup;
        variables.push(("D2D_SIGNUP", "open"));
        let open = read(&variables).ok().unwrap().signup;

        assert!(closed.allows("ada@example.com"));
        assert!(!closed.allows("bob@example.com"));
        assert!(open.allows("bob@example.com"));
    }

    #[test]
    fn the_port_of_the_mail_server_follows_its_encryption() {
        for (mode, port) in [("starttls", 587), ("tls", 465), ("none", 25)] {
            let mut variables = REQUIRED.to_vec();
            variables.push(("D2D_SMTP_TLS", mode));

            assert_eq!(read(&variables).ok().unwrap().mail.port, port, "{mode}");
        }
    }

    #[test]
    fn a_mail_password_needs_a_user_and_encryption() {
        for extra in [
            &[("D2D_SMTP_USERNAME", "mailer")][..],
            &[("D2D_SMTP_PASSWORD", "fake-password")],
            &[
                ("D2D_SMTP_USERNAME", "mailer"),
                ("D2D_SMTP_PASSWORD", "fake-password"),
                ("D2D_SMTP_TLS", "none"),
            ],
        ] {
            let mut variables = REQUIRED.to_vec();
            variables.extend_from_slice(extra);

            assert!(read(&variables).is_err(), "{extra:?}");
        }
    }

    #[test]
    fn a_missing_or_empty_required_value_is_named() {
        for (name, _) in REQUIRED {
            let mut variables = REQUIRED.to_vec();
            variables.retain(|(key, _)| *key != name);
            variables.push((name, " "));

            let error = read(&variables).err().unwrap();

            assert_eq!(error.to_string(), format!("{name} is required"));
        }
    }

    #[test]
    fn trusted_proxies_take_ranges_and_addresses() {
        let mut variables = REQUIRED.to_vec();
        variables.push(("D2D_TRUSTED_PROXIES", "192.0.2.0/24, 2001:db8::1"));

        let config = read(&variables).ok().unwrap();

        assert_eq!(
            config.trusted_proxies,
            [
                "192.0.2.0/24".parse().unwrap(),
                "2001:db8::1/128".parse().unwrap()
            ]
        );
    }

    #[test]
    fn wrong_values_are_refused() {
        for (name, value) in [
            ("D2D_PUBLIC_URL", "data.example.com"),
            ("D2D_PUBLIC_URL", "ftp://data.example.com"),
            ("D2D_TRUSTED_PROXIES", "everyone"),
            ("D2D_APP_SOCKETS_MAX", "0"),
            ("D2D_APP_SOCKETS_MAX_PER_ADDRESS", "many"),
            ("D2D_RUNNER_SOCKETS_MAX", "-1"),
            ("D2D_APP_SOCKETS_MAX_PER_ACCOUNT", "0"),
            ("D2D_PASSWORD_HASHES_MAX", "0"),
            ("D2D_PROJECT_MEMBERS_MAX", "0"),
            ("D2D_SMTP_FROM", "nobody"),
            ("D2D_SMTP_TLS", "ssl"),
            ("D2D_SMTP_PORT", "mail"),
            ("D2D_SIGNUP", "maybe"),
            ("D2D_SIGNUP_ALLOWED_EMAILS", "not-an-address"),
            ("D2D_RUNNER_IMAGE", "runner; echo no"),
            ("D2D_RUNNER_IMAGE", "--privileged"),
            (
                "D2D_RUNNER_PACKAGES_URL",
                "https://github.com/example/repo;rm",
            ),
            (
                "D2D_RUNNER_PACKAGES_URL",
                "https://user:pass@github.com/example/repo",
            ),
            ("D2D_RUNNER_PACKAGES_URL", "ftp://example.com/pkg"),
            ("D2D_RUNNER_VERSION", "v0.1.0"),
            ("D2D_RUNNER_VERSION", "0.1"),
            ("D2D_RUNNER_VERSION", "0.1.0;id"),
        ] {
            let mut variables = REQUIRED.to_vec();
            variables.retain(|(key, _)| *key != name);
            variables.push((name, value));

            assert!(read(&variables).is_err(), "{name}={value}");
        }
    }
}
