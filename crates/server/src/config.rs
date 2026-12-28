use std::{num::NonZeroUsize, path::PathBuf};

use ipnet::IpNet;
use url::Url;

const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:8081";
const DEFAULT_APP_SOCKETS_MAX: usize = 1000;
/// Room for an office behind one address, where each person has several tabs open.
const DEFAULT_APP_SOCKETS_MAX_PER_ADDRESS: usize = 100;
const DEFAULT_RUNNER_SOCKETS_MAX: usize = 1000;
const DEFAULT_RUNNER_SOCKETS_MAX_PER_ADDRESS: usize = 20;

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
    /// Open `/ws/app` websockets, in total and from one visitor address.
    pub app_sockets_max: usize,
    pub app_sockets_max_per_address: usize,
    /// Open `/ws/runner` websockets, in total and from one address.
    pub runner_sockets_max: usize,
    pub runner_sockets_max_per_address: usize,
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
        })
    }

    pub fn is_https(&self) -> bool {
        self.public_origin.starts_with("https://")
    }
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

    const REQUIRED: [(&str, &str); 2] = [
        ("D2D_DATABASE_URL", "postgres://db.example.com/data2dash"),
        ("D2D_PUBLIC_URL", "https://data.example.com/"),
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
        ] {
            let mut variables = REQUIRED.to_vec();
            variables.retain(|(key, _)| *key != name);
            variables.push((name, value));

            assert!(read(&variables).is_err(), "{name}={value}");
        }
    }
}
