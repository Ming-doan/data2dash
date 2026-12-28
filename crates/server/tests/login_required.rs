//! Every operation of the API has its line here, public or behind the login. A new route fails
//! this test until somebody has decided who may use it. The rights that a route needs can
//! become more kinds of `Access`.

mod support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use data2dash_server::app;
use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Access {
    Public,
    LoggedIn,
}

use Access::{LoggedIn, Public};

const ROUTES: &[(&str, &str, Access)] = &[
    ("GET", "/api/v1", Public),
    ("POST", "/api/v1/auth/register", Public),
    ("POST", "/api/v1/auth/verify", Public),
    ("POST", "/api/v1/auth/resend", Public),
    ("POST", "/api/v1/auth/login", Public),
    ("POST", "/api/v1/auth/logout", Public),
    ("POST", "/api/v1/auth/forgot-password", Public),
    ("POST", "/api/v1/auth/reset-password", Public),
    ("GET", "/api/v1/auth/me", LoggedIn),
    ("POST", "/api/v1/auth/password", LoggedIn),
    ("GET", "/api/v1/auth/sessions", LoggedIn),
    ("DELETE", "/api/v1/auth/sessions", LoggedIn),
    ("DELETE", "/api/v1/auth/sessions/{id}", LoggedIn),
];

#[tokio::test]
async fn every_operation_is_listed() {
    let mut served: Vec<_> = support::operations()
        .into_iter()
        .map(|(method, path)| format!("{method} {path}"))
        .collect();
    let mut listed: Vec<_> = ROUTES
        .iter()
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect();
    served.sort();
    listed.sort();

    assert_eq!(served, listed, "add or remove the line in `ROUTES`");
}

#[sqlx::test]
async fn only_public_routes_answer_without_a_login(db: PgPool) {
    let app = app::router(support::state(db));

    for &(method, path, access) in ROUTES {
        let path = path.replace("{id}", &uuid::Uuid::nil().to_string());
        let request = Request::builder()
            .method(method)
            .uri(&path)
            .header(header::ORIGIN, support::PUBLIC_URL)
            .body(Body::empty())
            .unwrap();

        let response = support::send(&app, "198.51.100.1", request).await;

        if access == LoggedIn {
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path}"
            );
            assert_eq!(support::json(response).await["code"], "not_logged_in");
        } else {
            assert_ne!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path}"
            );
        }
    }
}
