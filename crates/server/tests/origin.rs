//! Every request that changes data must come from our own pages.

mod support;

use axum::{
    body::Body,
    http::{Method, Request, header},
};
use data2dash_server::{app, features};
use sqlx::PgPool;

/// Every address of the API that changes data, as the OpenAPI document lists them.
fn writes() -> Vec<(Method, String)> {
    let (_, document) = features::routes().split_for_parts();
    let document = serde_json::to_value(document).unwrap();
    let mut writes = Vec::new();
    for (path, operations) in document["paths"].as_object().unwrap() {
        for method in operations.as_object().unwrap().keys() {
            if method != "get" {
                let method = method.to_uppercase().parse().unwrap();
                writes.push((method, path.replace("{id}", &uuid::Uuid::nil().to_string())));
            }
        }
    }
    writes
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
