//! Rate limits count the visitor's address, which forwarded headers change only behind a
//! trusted proxy.

mod support;

use axum::{
    Router,
    body::Body,
    http::{Request, Response, StatusCode},
};
use data2dash_server::{app, state::AppState};
use sqlx::PgPool;

/// The burst is 100. Twice as many requests reach the limit even on a slow machine, where a few
/// are allowed again while the test still sends.
const REQUESTS: u8 = 200;

fn server(db: PgPool) -> Router {
    let config = support::config(&[("D2D_TRUSTED_PROXIES", "192.0.2.0/24")]);
    app::router(AppState::new(db, config))
}

/// Sends requests, each with its own `X-Forwarded-For`, until one is refused.
async fn first_refusal(
    app: &Router,
    peer: &str,
    forwarded: impl Fn(u8) -> String,
) -> Option<Response<Body>> {
    for number in 0..REQUESTS {
        let request = Request::get("/api/v1")
            .header("x-forwarded-for", forwarded(number))
            .body(Body::empty())
            .unwrap();
        let response = support::send(app, peer, request).await;
        if response.status() != StatusCode::OK {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            return Some(response);
        }
    }
    None
}

#[sqlx::test]
async fn forged_headers_do_not_escape_the_limit(db: PgPool) {
    let app = server(db);

    let refused = first_refusal(&app, "198.51.100.1", |n| format!("203.0.113.{n}")).await;

    assert!(refused.is_some());
}

#[sqlx::test]
async fn visitors_behind_the_proxy_have_their_own_limits(db: PgPool) {
    let app = server(db);

    let refused = first_refusal(&app, "192.0.2.1", |n| format!("203.0.113.{n}")).await;

    assert!(refused.is_none());
}

#[sqlx::test]
async fn a_refused_request_says_when_to_retry(db: PgPool) {
    let app = server(db);

    let refused = first_refusal(&app, "192.0.2.1", |_| "203.0.113.1".into())
        .await
        .expect("one visitor reaches the limit");

    assert!(refused.headers().contains_key("retry-after"));
    let body = support::json(refused).await;
    assert_eq!(body["code"], "rate_limited");
    assert_eq!(body["message_key"], "errors.rate_limited");
    assert!(body["details"]["retry_after_seconds"].is_number());
}

#[sqlx::test]
async fn probes_have_no_limit(db: PgPool) {
    let app = server(db);

    for _ in 0..REQUESTS {
        assert_eq!(
            support::get(&app, "/healthz").await.status(),
            StatusCode::OK
        );
    }
}
