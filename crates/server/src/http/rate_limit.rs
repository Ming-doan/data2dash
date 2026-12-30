//! Limits for each visitor address. A feature adds a stricter one to its own routes.

use std::{net::IpAddr, sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use governor::{
    DefaultKeyedRateLimiter, Quota, RateLimiter, clock::Clock, middleware::NoOpMiddleware,
};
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

/// Keyed per-client limiter used when only one HTTP method on a shared path is rate-limited.
#[derive(Clone)]
pub struct MethodClientLimiter {
    method: Method,
    limiter: Arc<DefaultKeyedRateLimiter<IpAddr>>,
}

impl MethodClientLimiter {
    pub fn new(method: Method, replenish: Duration, burst: u32) -> Self {
        let burst = burst.try_into().expect("burst is not zero");
        let quota = Quota::with_period(replenish)
            .expect("replenish is not zero")
            .allow_burst(burst);
        let limiter = Arc::new(RateLimiter::dashmap(quota));
        let weak = Arc::downgrade(&limiter);
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticks.tick().await;
                let Some(limiter) = weak.upgrade() else {
                    break;
                };
                limiter.retain_recent();
                limiter.shrink_to_fit();
            }
        });
        Self { method, limiter }
    }

    pub async fn check(&self, request: Request<Body>, next: Next) -> Result<Response, ApiError> {
        if request.method() == self.method {
            let key = request
                .extensions()
                .get::<ClientIp>()
                .map(|client| client.network())
                .ok_or_else(|| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
            if let Err(refused) = self.limiter.check_key(&key) {
                let wait = refused.wait_time_from(self.limiter.clock().now());
                return Err(too_many_requests(wait.as_secs().max(1)));
            }
        }
        Ok(next.run(request).await)
    }
}
