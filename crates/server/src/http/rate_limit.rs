//! Limits for each visitor address. A feature adds a stricter one to its own routes.

use std::{net::IpAddr, sync::Arc, time::Duration};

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
            .map(|client| client.network())
            .ok_or(GovernorError::UnableToExtractKey)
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
            // Dropping entries alone keeps the table at the size of the largest burst.
            limiter.shrink_to_fit();
        }
    });
}

/// The error of every limit on how often something may be done.
pub fn too_many_requests(retry_after_seconds: u64) -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited")
        .with_details(json!({ "retry_after_seconds": retry_after_seconds }))
}

fn refuse(error: GovernorError) -> Response {
    let GovernorError::TooManyRequests { wait_time, headers } = error else {
        return ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR).into_response();
    };
    let mut response = too_many_requests(wait_time).into_response();
    response.headers_mut().extend(headers.unwrap_or_default());
    response
}
