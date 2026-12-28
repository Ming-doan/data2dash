//! An outgoing proxy, as `HTTPS_PROXY` names it. The proxy sees only the name of the server,
//! because the TLS connection goes through it untouched.

use std::io;

use base64::{Engine, prelude::BASE64_STANDARD};
use percent_encoding::percent_decode_str;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use super::{BoxStream, ConnectError, ServerAddress, SettingError, tcp, tls::Trust};

const MAX_ANSWER_BYTES: usize = 8 * 1024;

/// No `Debug`, because the address of a proxy can hold a password.
#[derive(Default)]
pub struct ProxySettings {
    https: Option<Proxy>,
    /// Hosts that are reached directly.
    except: Vec<String>,
}

pub struct Proxy {
    url: Url,
}

impl ProxySettings {
    /// Reads `HTTPS_PROXY` and `NO_PROXY`, in capital or small letters.
    pub fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Self, SettingError> {
        let either = |names: [&str; 2]| {
            let mut values = names.into_iter().filter_map(&variable);
            values.find(|value| !value.trim().is_empty())
        };
        let https = either(["HTTPS_PROXY", "https_proxy"]);
        let except = either(["NO_PROXY", "no_proxy"]).unwrap_or_default();
        Ok(Self {
            https: https.map(|value| Proxy::parse(&value)).transpose()?,
            except: except
                .split(',')
                .map(|entry| {
                    entry
                        .trim()
                        .trim_start_matches("*.")
                        .trim_start_matches('.')
                })
                .filter(|entry| !entry.is_empty())
                .map(str::to_lowercase)
                .collect(),
        })
    }

    pub(super) fn for_server(&self, server: &ServerAddress) -> Option<&Proxy> {
        let host = server.host();
        let is_excepted = self.except.iter().any(|entry| {
            let suffix = host.strip_suffix(entry.as_str());
            entry == "*" || suffix.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        });
        self.https
            .as_ref()
            .filter(|_| server.is_https() && !is_excepted)
    }
}

impl Proxy {
    fn parse(value: &str) -> Result<Self, SettingError> {
        let invalid = |reason| SettingError {
            name: "HTTPS_PROXY",
            reason,
        };
        let value = value.trim();
        // Many tools accept `proxy.example.com:3128`.
        let url = if value.contains("://") {
            Url::parse(value)
        } else {
            Url::parse(&format!("http://{value}"))
        };
        let url = url.map_err(|_| invalid("it is not an address"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(invalid("it must start with http:// or https://"));
        }
        Ok(Self { url })
    }

    /// The header for a proxy with a login.
    fn authorization(&self) -> String {
        if self.url.username().is_empty() && self.url.password().is_none() {
            return String::new();
        }
        let mut login = percent_decode_str(self.url.username()).collect::<Vec<u8>>();
        login.push(b':');
        login.extend(percent_decode_str(self.url.password().unwrap_or_default()));
        format!(
            "Proxy-Authorization: Basic {}\r\n",
            BASE64_STANDARD.encode(login)
        )
    }
}

/// Asks the proxy to connect us to the server.
pub(super) async fn tunnel(
    proxy: &Proxy,
    server: &ServerAddress,
    trust: &Trust,
) -> Result<BoxStream, ConnectError> {
    let host = proxy.url.host_str().unwrap_or_default();
    let port = proxy.url.port_or_known_default().unwrap_or(80);
    let mut stream = tcp(host, port).await.map_err(ConnectError::Proxy)?;
    if proxy.url.scheme() == "https" {
        stream = trust
            .connect(host, stream)
            .await
            .map_err(ConnectError::Proxy)?;
    }

    let target = format!("{}:{}", server.host(), server.port());
    let request = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{}\r\n",
        proxy.authorization()
    );
    let answer = async {
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        read_status(&mut stream).await
    };
    match answer.await.map_err(ConnectError::Proxy)? {
        200..300 => Ok(stream),
        status => Err(ConnectError::ProxyRefused(status)),
    }
}

/// Reads the headers byte by byte, because what follows them belongs to the server.
async fn read_status(stream: &mut BoxStream) -> io::Result<u16> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "no HTTP answer");
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        if answer.len() == MAX_ANSWER_BYTES {
            return Err(invalid());
        }
        answer.push(stream.read_u8().await?);
    }
    let answer = String::from_utf8_lossy(&answer);
    let mut words = answer.split_ascii_whitespace();
    words
        .next()
        .filter(|version| version.starts_with("HTTP/1."))
        .and_then(|_| words.next()?.parse().ok())
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(variables: &[(&str, &str)]) -> Result<ProxySettings, SettingError> {
        ProxySettings::read(|name| {
            let mut found = variables.iter().filter(|(key, _)| *key == name);
            found.next().map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn some_hosts_are_reached_directly() {
        let is_used = |no_proxy: &str, server: &str| {
            let settings = settings(&[
                ("https_proxy", "proxy.example.com:3128"),
                ("NO_PROXY", no_proxy),
            ]);
            let server = ServerAddress::parse(server).unwrap();
            settings.unwrap().for_server(&server).is_some()
        };

        assert!(is_used("", "https://data.example.com"));
        assert!(is_used("other.example.com", "https://data.example.com"));
        assert!(is_used("ata.example.com", "https://data.example.com"));
        assert!(!is_used(
            "a.test, Data.example.com",
            "https://data.example.com"
        ));
        for domain in ["example.com", ".example.com", "*.example.com", "*"] {
            assert!(!is_used(domain, "https://data.example.com"), "{domain}");
        }
        assert!(!is_used("", "http://localhost:8080"));
    }

    #[test]
    fn a_login_is_decoded_and_never_part_of_an_error() {
        let proxy = Proxy::parse("http://user:p%40ss@proxy.example.com:3128").unwrap();
        let expected = BASE64_STANDARD.encode("user:p@ss");
        assert_eq!(
            proxy.authorization(),
            format!("Proxy-Authorization: Basic {expected}\r\n")
        );

        let error = settings(&[("HTTPS_PROXY", "socks5://user:hidden@proxy.example.com")]);
        assert!(!error.err().unwrap().to_string().contains("hidden"));
    }
}
