//! Every request that changes data must come from our own pages.

mod support;

use axum::{
    body::Body,
    http::{Method, Request, header},
};
use data2dash_server::app;
use sqlx::PgPool;

/// Every address of the API that changes data.
fn writes() -> Vec<(Method, String)> {
    let nil = uuid::Uuid::nil().to_string();
    support::operations()
        .into_iter()
        .filter(|(method, _)| method != Method::GET)
        .map(|(method, path)| (method, path.replace("{id}", &nil)))
        .collect()
}

#[sqlx::test]
async fn requests_from_elsewhere_are_refused(db: PgPool) {
    let app = app::router(support::state(db));
    let writes = writes();
    assert!(writes.len() >= 10, "{writes:?}");

    for (method, path) in writes {
        for origin in [None, Some("https://evil.example.com"), Some("null")] {
            let mut request = Request::builder().method(method.clone()).uri(&path);
            if let Some(origin) = origin {
                request = request.header(header::ORIGIN, origin);
            }
            let request = request.body(Body::empty()).unwrap();

            let response = support::send(&app, "198.51.100.1", request).await;

            assert_eq!(response.status(), 403, "{method} {path} {origin:?}");
            assert_eq!(support::json(response).await["code"], "origin_not_allowed");
        }
    }
}
