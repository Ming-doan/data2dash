//! Headers, limits, error shape and the web app.

mod support;

use axum::{
    Router,
    body::{Body, Bytes},
    http::{Request, StatusCode},
    routing::post,
};
use data2dash_server::{app, state::AppState};
use sqlx::PgPool;
use support::folder::TestFolder;

/// The folder is a new one for each test, because they run at the same time.
fn web_app() -> TestFolder {
    let dir = TestFolder::new();
    std::fs::create_dir(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<title>app</title>").unwrap();
    std::fs::write(dir.join("assets/app-1a2b.js"), "export {}").unwrap();
    dir
}

/// The folder must live as long as the app is used.
fn with_web_app(db: PgPool, public_url: &str) -> (Router, TestFolder) {
    let dir = web_app();
    let config = support::config(&[
        ("D2D_PUBLIC_URL", public_url),
        ("D2D_WEB_DIR", dir.to_str().unwrap()),
    ]);
    (app::router(AppState::new(db, config)), dir)
}

#[sqlx::test]
async fn every_answer_has_the_security_headers(db: PgPool) {
    let (app, _dir) = with_web_app(db, support::PUBLIC_URL);

    for path in ["/", "/api/v1", "/api/v1/missing", "/healthz"] {
        let response = support::get(&app, path).await;
        let headers = response.headers();
        let policy = headers["content-security-policy"].to_str().unwrap();

        assert!(policy.contains("script-src 'self';"), "{path}: {policy}");
        assert_eq!(headers["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(headers["x-frame-options"], "DENY", "{path}");
        assert_eq!(headers["referrer-policy"], "same-origin", "{path}");
        assert!(headers.contains_key("strict-transport-security"), "{path}");
        assert!(headers.contains_key("x-request-id"), "{path}");
    }
}

#[sqlx::test]
async fn plain_http_has_no_strict_transport_security(db: PgPool) {
    let (app, _dir) = with_web_app(db, "http://localhost:8080");

    let response = support::get(&app, "/").await;

    assert!(!response.headers().contains_key("strict-transport-security"));
}

#[sqlx::test]
async fn pages_of_the_web_app_open_the_index(db: PgPool) {
    let (app, _dir) = with_web_app(db, support::PUBLIC_URL);

    for path in ["/", "/projects/1"] {
        let response = support::get(&app, path).await;

        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()["cache-control"], "no-cache", "{path}");
        assert_eq!(support::text(response).await, "<title>app</title>");
    }
}

#[sqlx::test]
async fn assets_are_cached_and_missing_ones_are_not_pages(db: PgPool) {
    let (app, _dir) = with_web_app(db, support::PUBLIC_URL);

    let found = support::get(&app, "/assets/app-1a2b.js").await;
    let missing = support::get(&app, "/assets/app-old.js").await;

    assert_eq!(found.status(), StatusCode::OK);
    assert!(
        found.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(!missing.headers().contains_key("cache-control"));
}

#[sqlx::test]
async fn unknown_api_addresses_answer_in_json(db: PgPool) {
    let (app, _dir) = with_web_app(db, support::PUBLIC_URL);

    for path in [
        "/api",
        "/api/",
        "/api//x",
        "/api/v1/",
        "/api/v1/missing",
        "/api/auth/x/callback",
        "/ws",
        "/ws/",
        "/ws/missing",
    ] {
        let response = support::get(&app, path).await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.headers()["cache-control"], "no-store", "{path}");
        assert_eq!(support::json(response).await["code"], "not_found");
    }
}

#[sqlx::test]
async fn a_wrong_method_answers_in_json_and_names_the_right_ones(db: PgPool) {
    let app = app::router(support::state(db));
    let request = Request::delete("/api/v1")
        .header("origin", support::PUBLIC_URL)
        .body(Body::empty())
        .unwrap();

    let response = support::send(&app, "198.51.100.1", request).await;

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(response.headers().contains_key("allow"));
    assert_eq!(support::json(response).await["code"], "method_not_allowed");
}

#[sqlx::test]
async fn large_bodies_are_refused(db: PgPool) {
    let api = Router::new().route(
        "/api/v1/upload",
        post(async |_: Bytes| StatusCode::NO_CONTENT),
    );
    let app = app::assemble(support::state(db), api);
    let upload = |size| {
        Request::post("/api/v1/upload")
            .header("origin", support::PUBLIC_URL)
            .body(Body::from(vec![0; size]))
            .unwrap()
    };

    let fits = support::send(&app, "198.51.100.1", upload(1024 * 1024)).await;
    let too_large = support::send(&app, "198.51.100.1", upload(1024 * 1024 + 1)).await;

    assert_eq!(fits.status(), StatusCode::NO_CONTENT);
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(support::json(too_large).await["code"], "payload_too_large");
}

#[sqlx::test]
async fn landing_and_legal_pages_serve_when_present_while_app_routes_open_index(db: PgPool) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("web-landing");
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::create_dir_all(dir.join("vi")).unwrap();
    std::fs::write(dir.join("index.html"), "<title>app</title>").unwrap();
    std::fs::write(dir.join("landing.html"), "<title>landing-en</title>").unwrap();
    std::fs::write(dir.join("vi.html"), "<title>landing-vi</title>").unwrap();
    std::fs::write(dir.join("privacy.html"), "<title>privacy-en</title>").unwrap();
    std::fs::write(dir.join("terms.html"), "<title>terms-en</title>").unwrap();
    std::fs::write(dir.join("vi/privacy.html"), "<title>privacy-vi</title>").unwrap();
    std::fs::write(dir.join("vi/terms.html"), "<title>terms-vi</title>").unwrap();
    std::fs::write(dir.join("sitemap.xml"), "<urlset />").unwrap();

    let config = support::config(&[
        ("D2D_PUBLIC_URL", support::PUBLIC_URL),
        ("D2D_WEB_DIR", dir.to_str().unwrap()),
    ]);
    let app = app::router(AppState::new(db, config));

    for (path, expected) in [
        ("/", "<title>landing-en</title>"),
        ("/vi", "<title>landing-vi</title>"),
        ("/vi/", "<title>landing-vi</title>"),
        ("/privacy", "<title>privacy-en</title>"),
        ("/terms", "<title>terms-en</title>"),
        ("/vi/privacy", "<title>privacy-vi</title>"),
        ("/vi/terms", "<title>terms-vi</title>"),
        ("/sitemap.xml", "<urlset />"),
        ("/app", "<title>app</title>"),
        ("/login", "<title>app</title>"),
        ("/register", "<title>app</title>"),
    ] {
        let response = support::get(&app, path).await;

        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()["cache-control"], "no-cache", "{path}");
        assert_eq!(support::text(response).await, expected, "{path}");
    }
}
