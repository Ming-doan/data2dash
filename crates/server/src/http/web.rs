//! The built web app. Every path without a file opens `index.html`, so links into the app work.

use std::path::Path;

use axum::{
    Router,
    http::{HeaderValue, header::CACHE_CONTROL},
    middleware::map_response,
    response::Response,
};
use tower::ServiceBuilder;
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

const STATIC_PAGES: &[(&str, &str)] = &[
    ("/", "landing.html"),
    ("/vi", "vi.html"),
    ("/vi/", "vi.html"),
    ("/privacy", "privacy.html"),
    ("/privacy/", "privacy.html"),
    ("/terms", "terms.html"),
    ("/terms/", "terms.html"),
    ("/vi/privacy", "vi/privacy.html"),
    ("/vi/privacy/", "vi/privacy.html"),
    ("/vi/terms", "vi/terms.html"),
    ("/vi/terms/", "vi/terms.html"),
];

pub fn router(dir: &Path) -> Router<AppState> {
    let pages = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    // Vite puts a hash into each name here. A missing file stays a 404, not a page.
    let assets = ServeDir::new(dir.join("assets"));

    let mut router = Router::new().nest_service(
        "/assets",
        ServiceBuilder::new()
            .layer(map_response(cache_forever))
            .service(assets),
    );

    for &(route, file) in STATIC_PAGES {
        let path = dir.join(file);
        if path.is_file() {
            router = router.route_service(
                route,
                ServiceBuilder::new()
                    .layer(map_response(revalidate))
                    .service(ServeFile::new(path)),
            );
        }
    }

    router.fallback_service(
        ServiceBuilder::new()
            .layer(map_response(revalidate))
            .service(pages),
    )
}

async fn cache_forever<B>(mut response: Response<B>) -> Response<B> {
    if response.status().is_success() {
        response.headers_mut().insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    response
}

async fn revalidate<B>(mut response: Response<B>) -> Response<B> {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}
