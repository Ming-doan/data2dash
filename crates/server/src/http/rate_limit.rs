//! Limits for each visitor address. A feature adds a stricter one to its own routes.

use std::{
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
};
use governor::middleware::NoOpMiddleware;
use serde_json::json;
use tower_governor::{
    GovernorError, GovernorLayer,
    governor::{GovernorConfig, GovernorConfigBuilder},
    key_extractor::KeyExtractor,
};

use super::client_ip::ClientIp;
use crate::error::ApiError;

#[derive(Clone, Copy)]
pub struct VisitorKey;

impl KeyExtractor for VisitorKey {
    type Key = IpAddr;

    fn extract<T>(&self, request: &Request<T>) -> Result<IpAddr, GovernorError> {
        request
            .extensions()
            .get::<ClientIp>()
            .map(|client| network_of(client.0))
            .ok_or(GovernorError::UnableToExtractKey)
    }
}

/// One IPv6 visitor usually owns a whole /64, so the limit counts that range.
fn network_of(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & (!0 << 64))),
    }
}

/// Allows `burst` requests at once, then one more after each `replenish`.
pub fn per_client(
    replenish: Duration,
    burst: u32,
) -> GovernorLayer<VisitorKey, NoOpMiddleware, Body> {
    let config: Arc<GovernorConfig<VisitorKey, NoOpMiddleware>> = Arc::new(
        GovernorConfigBuilder::default()
            .key_extractor(VisitorKey)
            .period(replenish)
            .burst_size(burst)
            .finish()
            .expect("the period and the burst are not zero"),
    );
    forget_idle_visitors(&config);
    GovernorLayer::new(config).error_handler(refuse)
}

fn forget_idle_visitors(config: &GovernorConfig<VisitorKey, NoOpMiddleware>) {
    let limiter = Arc::downgrade(config.limiter());
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(60));
        loop {
            ticks.tick().await;
            let Some(limiter) = limiter.upgrade() else {
                break;
            };
            limiter.retain_recent();
        }
    });
}

fn refuse(error: GovernorError) -> Response {
    let GovernorError::TooManyRequests { wait_time, headers } = error else {
        return ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR).into_response();
    };
    let mut response = ApiError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited")
        .with_details(json!({ "retry_after_seconds": wait_time }))
        .into_response();
    response.headers_mut().extend(headers.unwrap_or_default());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_addresses_of_one_network_share_a_limit() {
        let network = |address: &str| network_of(address.parse().unwrap());

        assert_eq!(network("2001:db8:0:1::2"), network("2001:db8:0:1:ffff::3"));
        assert_ne!(network("2001:db8:0:1::2"), network("2001:db8:0:2::2"));
        assert_ne!(network("192.0.2.1"), network("192.0.2.2"));
    }
}
