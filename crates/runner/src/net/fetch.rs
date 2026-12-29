//! SSRF-safe HTTPS fetcher with single-lookup pinned DNS validation and manual redirect checks.

use std::{
    error::Error as StdError,
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use futures_util::future::BoxFuture;
use reqwest::{
    Client, Method, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{ACCEPT_ENCODING, AUTHORIZATION, COOKIE, HeaderMap, HeaderName, HeaderValue},
    redirect::Policy,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    hosts::{ApprovedHosts, HostError, NormalizedHost, validate_https_url},
    ip::is_globally_routable_ip,
};

const USER_AGENT: &str = "Data2Dash-Runner/0.1";
const MAX_REQUEST_HEADERS: usize = 64;
const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;

const DISALLOWED_REQUEST_HEADERS: &[&str] = &[
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "cookie",
];

/// Abstraction over DNS resolution so tests can inject deterministic or adversarial answers.
pub trait DnsLookup: Send + Sync {
    fn lookup(&self, host: String, port: u16) -> BoxFuture<'_, io::Result<Vec<IpAddr>>>;
}

/// Default production DNS resolver backed by the operating system resolver.
#[derive(Debug, Default)]
pub struct SystemDnsLookup;

impl DnsLookup for SystemDnsLookup {
    fn lookup(&self, host: String, port: u16) -> BoxFuture<'_, io::Result<Vec<IpAddr>>> {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), port)).await?;
            Ok(addrs.map(|addr| addr.ip()).collect())
        })
    }
}

#[derive(Debug, thiserror::Error)]
enum DnsPolicyError {
    #[error("address is not globally routable")]
    BlockedAddress,
    #[error("dns lookup failed")]
    LookupFailed,
}

struct ValidatingResolver {
    lookup: Arc<dyn DnsLookup>,
    #[cfg(any(test, feature = "test-support"))]
    connect_override: Option<SocketAddr>,
}

impl Resolve for ValidatingResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.lookup.clone();
        let host = name.as_str().to_owned();
        #[cfg(any(test, feature = "test-support"))]
        let connect_override = self.connect_override;

        Box::pin(async move {
            if let Ok(ip) = host.parse::<IpAddr>() {
                if !is_globally_routable_ip(ip) {
                    return Err(
                        Box::new(DnsPolicyError::BlockedAddress) as Box<dyn StdError + Send + Sync>
                    );
                }
                #[cfg(any(test, feature = "test-support"))]
                if let Some(addr) = connect_override {
                    return Ok(Box::new(std::iter::once(addr)) as Addrs);
                }
                return Ok(Box::new(std::iter::once(SocketAddr::new(ip, 443))) as Addrs);
            }

            let ips = lookup.lookup(host, 443).await.map_err(|_| {
                Box::new(DnsPolicyError::LookupFailed) as Box<dyn StdError + Send + Sync>
            })?;
            if ips.is_empty() {
                return Err(
                    Box::new(DnsPolicyError::LookupFailed) as Box<dyn StdError + Send + Sync>
                );
            }

            for ip in &ips {
                if !is_globally_routable_ip(*ip) {
                    return Err(
                        Box::new(DnsPolicyError::BlockedAddress) as Box<dyn StdError + Send + Sync>
                    );
                }
            }

            #[cfg(any(test, feature = "test-support"))]
            if let Some(addr) = connect_override {
                return Ok(Box::new(std::iter::once(addr)) as Addrs);
            }

            let addrs: Vec<SocketAddr> =
                ips.into_iter().map(|ip| SocketAddr::new(ip, 443)).collect();
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Request parameters accepted from untrusted scripts via `ctx.fetch`.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// Response returned to the script sandbox.
#[derive(Clone, Debug)]
pub struct FetchResponse {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Per-run fetch limits enforced by [`SafeFetcher`].
#[derive(Clone, Debug)]
pub struct FetchBudget {
    remaining_requests: Arc<AtomicU32>,
    pub max_redirects: u32,
    pub max_response_bytes: usize,
    pub max_request_bytes: usize,
}

impl FetchBudget {
    #[must_use]
    pub fn new(
        max_requests: u32,
        max_redirects: u32,
        max_response_bytes: usize,
        max_request_bytes: usize,
    ) -> Self {
        Self {
            remaining_requests: Arc::new(AtomicU32::new(max_requests)),
            max_redirects,
            max_response_bytes,
            max_request_bytes,
        }
    }

    #[must_use]
    pub fn remaining_requests(&self) -> u32 {
        self.remaining_requests.load(Ordering::Relaxed)
    }

    fn take_request(&self) -> Result<(), FetchError> {
        self.remaining_requests
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                cur.checked_sub(1)
            })
            .map(|_| ())
            .map_err(|_| FetchError::TooManyRequests)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("URL is not valid")]
    InvalidUrl,
    #[error("only https URLs on port 443 are allowed")]
    UnsupportedSchemeOrPort,
    #[error("host is not in the approved list")]
    HostNotApproved,
    #[error("address is not globally routable")]
    BlockedAddress,
    #[error("redirect blocked: {0}")]
    RedirectBlocked(&'static str),
    #[error("fetch request limit exceeded")]
    TooManyRequests,
    #[error("request body exceeds maximum allowed size")]
    RequestTooLarge,
    #[error("response body exceeds maximum allowed size")]
    ResponseTooLarge,
    #[error("HTTP method or header is not allowed")]
    InvalidRequest,
    #[error("fetch timed out")]
    Timeout,
    #[error("fetch cancelled")]
    Cancelled,
    #[error("HTTPS request failed")]
    RequestFailed,
    #[error("HTTPS request failed; scripts connect directly and do not use HTTPS_PROXY")]
    ProxyBypassedFailed,
}

impl From<HostError> for FetchError {
    fn from(err: HostError) -> Self {
        match err {
            HostError::InvalidHost | HostError::InvalidUrl => Self::InvalidUrl,
            HostError::UnsupportedSchemeOrPort => Self::UnsupportedSchemeOrPort,
            HostError::BlockedAddress => Self::BlockedAddress,
        }
    }
}

/// Outbound HTTPS client enforcing approved hosts, public-only IPs, single-lookup DNS pinning,
/// manual redirect validation, and body caps.
#[derive(Clone)]
pub struct SafeFetcher {
    client: Client,
}

impl SafeFetcher {
    /// Builds the production fetcher using system DNS and system root CAs.
    pub fn system() -> Result<Self, FetchError> {
        Self::with_dns(Arc::new(SystemDnsLookup))
    }

    /// Builds a fetcher with a custom [`DnsLookup`] implementation.
    pub fn with_dns(lookup: Arc<dyn DnsLookup>) -> Result<Self, FetchError> {
        let resolver = Arc::new(ValidatingResolver {
            lookup,
            #[cfg(any(test, feature = "test-support"))]
            connect_override: None,
        });
        Self::build_client(resolver, None)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Builds a fetcher for hermetic tests using custom DNS, optional extra root CA PEM, and an
    /// optional socket override applied only *after* DNS IP validation succeeds.
    pub fn for_test(
        lookup: Arc<dyn DnsLookup>,
        extra_root_ca_pem: Option<&[u8]>,
        connect_override: Option<SocketAddr>,
    ) -> Result<Self, FetchError> {
        let resolver = Arc::new(ValidatingResolver {
            lookup,
            connect_override,
        });
        Self::build_client(resolver, extra_root_ca_pem)
    }

    fn build_client(
        resolver: Arc<ValidatingResolver>,
        extra_root_ca_pem: Option<&[u8]>,
    ) -> Result<Self, FetchError> {
        let mut builder = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .no_proxy()
            .pool_max_idle_per_host(0)
            .user_agent(USER_AGENT)
            .dns_resolver(resolver);

        if let Some(pem) = extra_root_ca_pem {
            let cert =
                reqwest::Certificate::from_pem(pem).map_err(|_| FetchError::RequestFailed)?;
            builder = builder.add_root_certificate(cert);
        }

        let client = builder.build().map_err(|_| FetchError::RequestFailed)?;
        Ok(Self { client })
    }

    /// Executes an HTTPS fetch respecting `approved`, `budget`, `deadline`, and `cancel`.
    pub async fn fetch(
        &self,
        req: FetchRequest,
        approved: &ApprovedHosts,
        budget: &FetchBudget,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<FetchResponse, FetchError> {
        let mut method = parse_method(&req.method)?;
        let mut headers = build_request_headers(&req.headers)?;
        let mut body = req.body;
        if let Some(ref bytes) = body
            && bytes.len() > budget.max_request_bytes
        {
            return Err(FetchError::RequestTooLarge);
        }

        let (mut current_url, mut current_host) = validate_target(&req.url, approved)?;
        let mut redirects = 0u32;

        loop {
            budget.take_request()?;

            let mut request_builder = self.client.request(method.clone(), current_url.clone());
            request_builder = request_builder.headers(headers.clone());
            request_builder = request_builder.header(ACCEPT_ENCODING, "identity");
            if let Some(ref payload) = body {
                request_builder = request_builder.body(payload.clone());
            }

            let response = tokio::select! {
                () = cancel.cancelled() => return Err(FetchError::Cancelled),
                () = tokio::time::sleep_until(deadline) => return Err(FetchError::Timeout),
                res = request_builder.send() => res.map_err(classify_reqwest_error)?,
            };

            let status = response.status();
            if is_redirect(status) {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(FetchError::RedirectBlocked("missing Location header"))?;

                if redirects >= budget.max_redirects {
                    return Err(FetchError::RedirectBlocked("too many redirects"));
                }
                redirects += 1;

                let next_url = current_url
                    .join(location)
                    .map_err(|_| FetchError::RedirectBlocked("invalid redirect URL"))?;
                let (validated_url, next_host) =
                    validate_redirect_target(next_url.as_str(), approved)?;

                if next_host != current_host {
                    headers.remove(AUTHORIZATION);
                    headers.remove(COOKIE);
                }

                if status == StatusCode::SEE_OTHER
                    || ((status == StatusCode::MOVED_PERMANENTLY || status == StatusCode::FOUND)
                        && method == Method::POST)
                {
                    method = Method::GET;
                    body = None;
                }

                current_url = validated_url;
                current_host = next_host;
                continue;
            }

            if let Some(content_len) = response.content_length()
                && content_len > budget.max_response_bytes as u64
            {
                return Err(FetchError::ResponseTooLarge);
            }

            let resp_headers = collect_response_headers(response.headers());
            let resp_body =
                read_bounded_body(response, budget.max_response_bytes, deadline, cancel).await?;

            return Ok(FetchResponse {
                status: status.as_u16(),
                url: current_url.to_string(),
                headers: resp_headers,
                body: resp_body,
            });
        }
    }
}

fn validate_target(
    raw: &str,
    approved: &ApprovedHosts,
) -> Result<(reqwest::Url, NormalizedHost), FetchError> {
    let (url, host) = validate_https_url(raw)?;
    if !approved.contains(&host) {
        return Err(FetchError::HostNotApproved);
    }
    Ok((url, host))
}

fn validate_redirect_target(
    raw: &str,
    approved: &ApprovedHosts,
) -> Result<(reqwest::Url, NormalizedHost), FetchError> {
    match validate_https_url(raw) {
        Ok((url, host)) => {
            if !approved.contains(&host) {
                return Err(FetchError::HostNotApproved);
            }
            Ok((url, host))
        }
        Err(HostError::UnsupportedSchemeOrPort) => {
            Err(FetchError::RedirectBlocked("disallowed scheme or port"))
        }
        Err(HostError::BlockedAddress) => Err(FetchError::BlockedAddress),
        Err(HostError::InvalidHost | HostError::InvalidUrl) => {
            Err(FetchError::RedirectBlocked("invalid redirect URL"))
        }
    }
}

fn parse_method(raw: &str) -> Result<Method, FetchError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        "HEAD" => Ok(Method::HEAD),
        _ => Err(FetchError::InvalidRequest),
    }
}

fn build_request_headers(raw: &[(String, String)]) -> Result<HeaderMap, FetchError> {
    if raw.len() > MAX_REQUEST_HEADERS {
        return Err(FetchError::InvalidRequest);
    }
    let mut total_bytes = 0usize;
    let mut map = HeaderMap::new();
    for (name, value) in raw {
        total_bytes = total_bytes
            .saturating_add(name.len())
            .saturating_add(value.len());
        if total_bytes > MAX_REQUEST_HEADER_BYTES {
            return Err(FetchError::InvalidRequest);
        }
        let lower = name.trim().to_ascii_lowercase();
        if DISALLOWED_REQUEST_HEADERS.contains(&lower.as_str()) {
            continue;
        }
        let header_name =
            HeaderName::from_bytes(lower.as_bytes()).map_err(|_| FetchError::InvalidRequest)?;
        let header_value = HeaderValue::from_str(value).map_err(|_| FetchError::InvalidRequest)?;
        map.try_append(header_name, header_value)
            .map_err(|_| FetchError::InvalidRequest)?;
    }
    Ok(map)
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

fn collect_response_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, value) in headers {
        let lower = name.as_str();
        if lower.eq_ignore_ascii_case("set-cookie") || lower.eq_ignore_ascii_case("set-cookie2") {
            continue;
        }
        if let Ok(val) = value.to_str() {
            out.push((lower.to_owned(), val.to_owned()));
        }
    }
    out
}

async fn read_bounded_body(
    mut response: reqwest::Response,
    max_bytes: usize,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, FetchError> {
    let mut body = Vec::new();
    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => return Err(FetchError::Cancelled),
            () = tokio::time::sleep_until(deadline) => return Err(FetchError::Timeout),
            next = response.chunk() => next.map_err(|_| FetchError::RequestFailed)?,
        };
        let Some(chunk) = chunk else {
            return Ok(body);
        };
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(FetchError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
}

fn classify_reqwest_error(err: reqwest::Error) -> FetchError {
    let mut source: Option<&(dyn StdError + 'static)> = Some(&err);
    while let Some(current) = source {
        if let Some(policy) = current.downcast_ref::<DnsPolicyError>() {
            return match policy {
                DnsPolicyError::BlockedAddress => FetchError::BlockedAddress,
                DnsPolicyError::LookupFailed => request_failed_error(),
            };
        }
        source = current.source();
    }
    request_failed_error()
}

fn request_failed_error() -> FetchError {
    if has_proxy_env() {
        FetchError::ProxyBypassedFailed
    } else {
        FetchError::RequestFailed
    }
}

fn has_proxy_env() -> bool {
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|key| std::env::var(key).is_ok_and(|v| !v.trim().is_empty()))
}
