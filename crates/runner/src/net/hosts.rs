//! Host normalization, approved-host allow-list, and HTTPS URL validation.

use std::{collections::HashSet, fmt, net::IpAddr};

use url::{Host, Url};

use super::ip::is_globally_routable_ip;

/// Canonical normalized host representation used identically across the approved list, address
/// validation, and outbound TLS/HTTP connections.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NormalizedHost {
    /// Canonical host form suitable for `Url::set_host` (IPv6 literals are bracketed).
    url_host: String,
    ip: Option<IpAddr>,
}

impl NormalizedHost {
    /// Host string formatted for URLs and `Url::host_str()` comparisons (IPv6 is `[...]`).
    #[must_use]
    pub fn as_url_host(&self) -> &str {
        &self.url_host
    }

    /// Returns the parsed IP address if this host is an IP literal.
    #[must_use]
    pub const fn ip(&self) -> Option<IpAddr> {
        self.ip
    }
}

impl fmt::Display for NormalizedHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url_host)
    }
}

/// Errors returned when validating an approved host entry or outbound URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("host is empty or contains invalid characters")]
    InvalidHost,
    #[error("url is not valid")]
    InvalidUrl,
    #[error("only https URLs on port 443 are allowed")]
    UnsupportedSchemeOrPort,
    #[error("address is not globally routable")]
    BlockedAddress,
}

/// Strictly parses and normalizes a bare host entry (no scheme, port, path, userinfo, or
/// wildcard). Rejects private/non-public IP literals immediately.
pub fn normalize_host(raw: &str) -> Result<NormalizedHost, HostError> {
    if raw.is_empty()
        || raw.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '/' | '\\' | '?' | '#' | '@' | '*' | '%')
        })
        || raw.contains("://")
    {
        return Err(HostError::InvalidHost);
    }

    // Bare IPv6 literals are accepted with or without `[...]`, while any other `:` indicates a port
    // or malformed authority and is rejected.
    let candidate = if raw.contains(':') && !raw.starts_with('[') {
        if raw.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{raw}]")
        } else {
            return Err(HostError::InvalidHost);
        }
    } else {
        raw.to_owned()
    };

    let parsed =
        Url::parse(&format!("https://{candidate}/")).map_err(|_| HostError::InvalidHost)?;
    if parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(HostError::InvalidHost);
    }

    normalize_parsed_host(&parsed)
}

fn normalize_parsed_host(url: &Url) -> Result<NormalizedHost, HostError> {
    match url.host() {
        Some(Host::Ipv4(v4)) => {
            let ip = IpAddr::V4(v4);
            if !is_globally_routable_ip(ip) {
                return Err(HostError::BlockedAddress);
            }
            Ok(NormalizedHost {
                url_host: v4.to_string(),
                ip: Some(ip),
            })
        }
        Some(Host::Ipv6(v6)) => {
            let ip = IpAddr::V6(v6);
            if !is_globally_routable_ip(ip) {
                return Err(HostError::BlockedAddress);
            }
            Ok(NormalizedHost {
                url_host: format!("[{v6}]"),
                ip: Some(ip),
            })
        }
        Some(Host::Domain(domain)) => {
            if domain.contains("..") {
                return Err(HostError::InvalidHost);
            }
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            if normalized.is_empty() {
                return Err(HostError::InvalidHost);
            }
            // Re-check in case a trailing-dot domain collapses to an IP literal or invalid label.
            if let Ok(ip) = normalized.parse::<IpAddr>() {
                if !is_globally_routable_ip(ip) {
                    return Err(HostError::BlockedAddress);
                }
                return Err(HostError::InvalidHost);
            }
            Ok(NormalizedHost {
                url_host: normalized,
                ip: None,
            })
        }
        None => Err(HostError::InvalidHost),
    }
}

/// Validates that `raw` is an `https://` URL on port 443 with no credentials, normalizes its host
/// in-place so the connection and allow-list use the exact same host string, and blocks
/// non-globally-routable IP literals.
pub fn validate_https_url(raw: &str) -> Result<(Url, NormalizedHost), HostError> {
    let mut url = Url::parse(raw).map_err(|_| HostError::InvalidUrl)?;
    if url.scheme() != "https" {
        return Err(HostError::UnsupportedSchemeOrPort);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HostError::InvalidUrl);
    }
    if let Some(port) = url.port()
        && port != 443
    {
        return Err(HostError::UnsupportedSchemeOrPort);
    }
    let host = normalize_parsed_host(&url)?;
    if url.host_str() != Some(host.as_url_host()) {
        url.set_host(Some(host.as_url_host()))
            .map_err(|_| HostError::InvalidUrl)?;
    }
    Ok((url, host))
}

/// Exact-match set of approved normalized hosts for a single script run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApprovedHosts {
    hosts: HashSet<NormalizedHost>,
}

impl ApprovedHosts {
    /// Parses and normalizes all approved host entries.
    pub fn parse<S: AsRef<str>>(raw: &[S]) -> Result<Self, HostError> {
        let mut hosts = HashSet::with_capacity(raw.len());
        for entry in raw {
            hosts.insert(normalize_host(entry.as_ref())?);
        }
        Ok(Self { hosts })
    }

    #[must_use]
    pub fn contains(&self, host: &NormalizedHost) -> bool {
        self.hosts.contains(host)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }
}
