//! Every operation of the API and every websocket has its line here, public or behind the
//! login. A new one fails this test until somebody has decided who may use it. The rights that a
//! route needs can become more kinds of `Access`.

mod support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    routing::get,
};
use data2dash_server::{app, features};
use sqlx::PgPool;
use utoipa_axum::router::OpenApiRouter;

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
    ("PATCH", "/api/v1/auth/me", LoggedIn),
    ("GET", "/api/v1/auth/account", LoggedIn),
    ("DELETE", "/api/v1/auth/account", LoggedIn),
    ("POST", "/api/v1/auth/password", LoggedIn),
    ("GET", "/api/v1/auth/sessions", LoggedIn),
    ("DELETE", "/api/v1/auth/sessions", LoggedIn),
    ("DELETE", "/api/v1/auth/sessions/{id}", LoggedIn),
    ("GET", "/api/v1/auth/providers", Public),
    ("POST", "/api/v1/auth/oauth/{provider}/start", Public),
    ("GET", "/api/auth/{provider}/callback", Public),
    ("GET", "/api/v1/auth/identities", LoggedIn),
    ("POST", "/api/v1/auth/identities/{provider}/link", LoggedIn),
    (
        "POST",
        "/api/v1/auth/identities/{provider}/unlink",
        LoggedIn,
    ),
    ("GET", "/api/v1/runners", LoggedIn),
    ("POST", "/api/v1/runners", LoggedIn),
    ("PATCH", "/api/v1/runners/{id}", LoggedIn),
    ("DELETE", "/api/v1/runners/{id}", LoggedIn),
    ("POST", "/api/v1/runners/{id}/pairing-code", LoggedIn),
    ("GET", "/api/v1/projects", LoggedIn),
    ("POST", "/api/v1/projects", LoggedIn),
    ("GET", "/api/v1/projects/{id}", LoggedIn),
    ("PATCH", "/api/v1/projects/{id}", LoggedIn),
    ("DELETE", "/api/v1/projects/{id}", LoggedIn),
    ("GET", "/api/v1/projects/{project_id}/connectors", LoggedIn),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/test",
        LoggedIn,
    ),
    ("GET", "/api/v1/projects/{project_id}/sources", LoggedIn),
    ("POST", "/api/v1/projects/{project_id}/sources", LoggedIn),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}",
        LoggedIn,
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/sources/{source_id}",
        LoggedIn,
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/sources/{source_id}",
        LoggedIn,
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/{source_id}/test",
        LoggedIn,
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/{source_id}/refresh",
        LoggedIn,
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/schemas",
        LoggedIn,
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables",
        LoggedIn,
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/columns",
        LoggedIn,
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}",
        LoggedIn,
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/sources/{source_id}/columns/{column_id}",
        LoggedIn,
    ),
    ("POST", "/api/v1/projects/{project_id}/files", LoggedIn),
    (
        "GET",
        "/api/v1/projects/{project_id}/files/{file_id}",
        LoggedIn,
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/files/{file_id}",
        LoggedIn,
    ),
    (
        "PUT",
        "/api/v1/projects/{project_id}/files/{file_id}/pieces/{index}",
        LoggedIn,
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/files/{file_id}/preview",
        LoggedIn,
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/files/{file_id}/import",
        LoggedIn,
    ),
    ("GET", "/ws/app", LoggedIn),
    ("GET", "/ws/runner", Public),
    ("GET", "/install.sh", Public),
    ("GET", "/install.sh.sha256", Public),
    ("GET", "/install.ps1", Public),
    ("GET", "/install.ps1.sha256", Public),
];

#[tokio::test]
async fn every_operation_is_listed() {
    let mut served: Vec<_> = support::operations()
        .into_iter()
        .map(|(method, path)| format!("{method} {path}"))
        .collect();
    let mut listed: Vec<_> = ROUTES
        .iter()
        .filter(|(_, path, _)| !path.starts_with("/ws"))
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect();
    served.sort();
    listed.sort();

    assert_eq!(served, listed, "add or remove the line in `ROUTES`");
    let public_websockets: Vec<_> = ROUTES
        .iter()
        .filter(|(_, path, access)| path.starts_with("/ws") && *access == Public)
        .map(|(_, path, _)| *path)
        .collect();
    assert_eq!(public_websockets, features::PUBLIC_WEBSOCKETS);
}

#[sqlx::test]
async fn only_public_routes_answer_without_a_login(db: PgPool) {
    let app = app::router(support::state(db));

    for &(method, path, access) in ROUTES {
        let nil = uuid::Uuid::nil().to_string();
        let path = path
            .replace("{id}", &nil)
            .replace("{project_id}", &nil)
            .replace("{source_id}", &nil)
            .replace("{table_id}", &nil)
            .replace("{column_id}", &nil)
            .replace("{provider}", "google");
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

#[sqlx::test]
async fn a_plain_route_among_the_public_ones_needs_a_login(db: PgPool) {
    let state = support::state(db);
    let public = OpenApiRouter::new().route("/api/v1/plain", get(async || ()));
    let api = features::guard(&state, public, OpenApiRouter::new());
    let app = app::assemble(state, api);

    let response = support::get(&app, "/api/v1/plain").await;

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
