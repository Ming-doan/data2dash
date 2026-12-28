use axum::Json;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::state::AppState;

#[derive(Serialize, ToSchema)]
struct About {
    name: &'static str,
    version: &'static str,
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(about))
}

/// Name and version of the server.
#[utoipa::path(get, path = "/api/v1", responses((status = OK, body = About)))]
async fn about() -> Json<About> {
    Json(About {
        name: "data2dash",
        version: env!("CARGO_PKG_VERSION"),
    })
}
