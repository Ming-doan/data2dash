use std::time::Instant;

use axum::{
    extract::{MatchedPath, Request},
    http::HeaderValue,
    middleware::Next,
    response::Response,
};
use tracing::Instrument;
use uuid::Uuid;

use super::client_ip::ClientIp;

/// Gives the request an ID and writes one line about it. Never add headers, bodies, or the raw
/// path and query: they carry cookies, passwords and tokens.
pub async fn log(request: Request, next: Next) -> Response {
    let request_id = Uuid::now_v7().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("(web)", MatchedPath::as_str)
        .to_owned();
    let is_probe = matches!(route.as_str(), "/healthz" | "/readyz");
    let client_ip = request
        .extensions()
        .get::<ClientIp>()
        .map(|client| client.0.to_string());
    let span = tracing::info_span!(
        "request",
        request_id,
        method = %request.method(),
        route,
        client_ip,
    );

    let started = Instant::now();
    let mut response = next.run(request).instrument(span.clone()).await;

    let status = response.status().as_u16();
    let latency_ms = started.elapsed().as_millis() as u64;
    span.in_scope(|| {
        if is_probe {
            tracing::debug!(status, latency_ms, "answered");
        } else {
            tracing::info!(status, latency_ms, "answered");
        }
    });
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}
