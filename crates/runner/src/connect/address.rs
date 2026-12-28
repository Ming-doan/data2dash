use std::fmt;

use url::{Host, Url};

use super::SettingError;

/// The public address of the platform server, for example `https://data.example.com`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAddress {
    url: Url,
}

impl ServerAddress {
    /// Plain `http` is only for a server on the same machine, because everything that the runner
    /// sends would be readable on the way.
    pub fn parse(value: &str) -> Result<Self, SettingError> {
        let invalid = |reason| SettingError {
            name: "D2D_SERVER_URL",
            reason,
        };
        let url = Url::parse(value.trim()).map_err(|_| invalid("it is not an address"))?;
        let is_local = match url.host() {
            Some(Host::Domain(name)) => name == "localhost",
            Some(Host::Ipv4(address)) => address.is_loopback(),
            Some(Host::Ipv6(address)) => address.is_loopback(),
            None => return Err(invalid("it has no host name")),
        };
        match url.scheme() {
            "https" => {}
            "http" if is_local => {}
            _ => return Err(invalid("it must start with https://")),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("it must not hold a user name or a password"));
        }
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            return Err(invalid("it must end after the host name"));
        }
        Ok(Self { url })
    }

    pub fn is_https(&self) -> bool {
        self.url.scheme() == "https"
    }

    pub fn host(&self) -> &str {
        self.url.host_str().expect("checked by `parse`")
    }

    pub fn port(&self) -> u16 {
        self.url
            .port_or_known_default()
            .expect("http and https have a default")
    }

    pub(super) fn websocket_url(&self) -> String {
        let scheme = if self.is_https() { "wss" } else { "ws" };
        format!("{scheme}://{}:{}/ws/runner", self.host(), self.port())
    }
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.url.origin().ascii_serialization())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_and_local_http_are_accepted() {
        for (value, url) in [
            (
                "https://data.example.com",
                "wss://data.example.com:443/ws/runner",
            ),
            (
                "https://data.example.com:8443/",
                "wss://data.example.com:8443/ws/runner",
            ),
            ("http://localhost:8080", "ws://localhost:8080/ws/runner"),
            ("http://127.0.0.1:8081", "ws://127.0.0.1:8081/ws/runner"),
            ("http://[::1]:8081", "ws://[::1]:8081/ws/runner"),
        ] {
            assert_eq!(ServerAddress::parse(value).unwrap().websocket_url(), url);
        }
    }

    #[test]
    fn other_addresses_are_refused_without_quoting_them() {
        for value in [
            "http://data.example.com",
            "http://localhost.example.com",
            "ftp://data.example.com",
            "https://user:hidden@data.example.com",
            "https://data.example.com/path",
            "data.example.com",
            "",
        ] {
            let error = ServerAddress::parse(value).unwrap_err().to_string();
            assert!(error.starts_with("D2D_SERVER_URL is not valid"));
            assert!(!error.contains("hidden"));
        }
    }
}
