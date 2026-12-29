//! Every request that changes data must come from our own pages.

mod support;

use axum::{
    body::Body,
    http::{Method, Request, header},
};
use data2dash_server::app;
use sqlx::PgPool;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, client::IntoClientRequest, http::HeaderValue},
};

/// Every address of the API that changes data.
fn writes() -> Vec<(Method, String)> {
    let nil = uuid::Uuid::nil().to_string();
    support::operations()
        .into_iter()
        .filter(|(method, _)| method != Method::GET)
        .map(|(method, path)| (method, path.replace("{id}", &nil)))
        .collect()
}

/// Runners are programs, not pages. They send no `Origin`, and any `Origin` is refused so a web
/// page cannot let its visitors try pairing codes on `/ws/runner`.
#[sqlx::test]
async fn the_websocket_of_runners_asks_for_no_origin(db: PgPool) {
    let server = support::start(support::state(db)).await;
    let url = format!("ws://{}/ws/runner", server.address);

    assert!(connect_async(&url).await.is_ok());

    for origin in [
        server.state.config.public_origin.as_str(),
        "https://evil.example.com",
        "null",
    ] {
        let mut request = url.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());

        let refused = connect_async(request).await;

        assert!(
            matches!(&refused, Err(Error::Http(answer)) if answer.status() == 403),
            "{origin}"
        );
    }
}

#[sqlx::test]
async fn requests_from_elsewhere_are_refused(db: PgPool) {
    let app = app::router(support::state(db));
    let writes = writes();
    assert!(writes.len() >= 10, "{writes:?}");

    for (index, (method, path)) in writes.into_iter().enumerate() {
        let peer = format!("198.51.100.{}", (index % 250) + 1);
        for origin in [None, Some("https://evil.example.com"), Some("null")] {
            let mut request = Request::builder().method(method.clone()).uri(&path);
            if let Some(origin) = origin {
                request = request.header(header::ORIGIN, origin);
            }
            let request = request.body(Body::empty()).unwrap();

            let response = support::send(&app, &peer, request).await;

            assert_eq!(response.status(), 403, "{method} {path} {origin:?}");
            assert_eq!(support::json(response).await["code"], "origin_not_allowed");
        }
    }
}
