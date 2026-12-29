//! Shared outbound address policy, host normalization, and SSRF-safe HTTPS client.

pub mod fetch;
pub mod hosts;
pub mod ip;

pub use fetch::{
    DnsLookup, FetchBudget, FetchError, FetchRequest, FetchResponse, SafeFetcher, SystemDnsLookup,
};
pub use hosts::{ApprovedHosts, HostError, NormalizedHost, normalize_host, validate_https_url};
pub use ip::is_globally_routable_ip;
