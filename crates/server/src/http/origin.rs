use axum::http::{HeaderMap, header::ORIGIN};

use crate::config::Config;

/// Whether the browser sent the request from our own pages.
pub fn is_ours(headers: &HeaderMap, config: &Config) -> bool {
    headers
        .get(ORIGIN)
        .is_some_and(|origin| origin.as_bytes() == config.public_origin.as_bytes())
}
