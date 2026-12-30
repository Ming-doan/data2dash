//! Every operation of the API and every websocket has its line in `support::routes::ROUTES`:
//! public, account-level login, or project-scoped with its `ProjectPermission`. A new route fails
//! this test until it is listed and given its access right.

mod support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    routing::get,
};
use data2dash_server::{app, features};
use sqlx::PgPool;
use support::routes::{ROUTES, RouteAccess};
use utoipa_axum::router::OpenApiRouter;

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

    for &(method, path, access) in ROUTES {
        if path.starts_with("/api/v1/projects/{") {
            assert!(
                matches!(access, RouteAccess::Project(_)),
                "project route {method} {path} must declare RouteAccess::Project(..)"
            );
        }
    }

    let public_websockets: Vec<_> = ROUTES
        .iter()
        .filter(|(_, path, access)| path.starts_with("/ws") && *access == RouteAccess::Public)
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
            .replace("{member_id}", &nil)
            .replace("{invitation_id}", &nil)
            .replace("{source_id}", &nil)
            .replace("{table_id}", &nil)
            .replace("{column_id}", &nil)
            .replace("{file_id}", &nil)
            .replace("{run_id}", &nil)
            .replace("{query_id}", &nil)
            .replace("{chat_id}", &nil)
            .replace("{turn_id}", &nil)
            .replace("{result_id}", &nil)
            .replace("{index}", "0")
            .replace("{provider}", "google");
        let request = Request::builder()
            .method(method)
            .uri(&path)
            .header(header::ORIGIN, support::PUBLIC_URL)
            .body(Body::empty())
            .unwrap();

        let response = support::send(&app, "198.51.100.1", request).await;

        if access != RouteAccess::Public {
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
