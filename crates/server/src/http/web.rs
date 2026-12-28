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

pub fn router(dir: &Path) -> Router<AppState> {
    let pages = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    // Vite puts a hash into each name here. A missing file stays a 404, not a page.
    let assets = ServeDir::new(dir.join("assets"));

    Router::new()
        .nest_service(
            "/assets",
            ServiceBuilder::new()
                .layer(map_response(cache_forever))
                .service(assets),
        )
        .fallback_service(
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
