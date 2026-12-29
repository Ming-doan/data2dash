//! Uploaded files. The server keeps nothing of them: it passes every piece on to the runner of the
//! project, which keeps the file.

mod routes;
mod types;

use utoipa_axum::{router::OpenApiRouter, routes};

use crate::state::AppState;

/// All behind the login, and all need the right to manage the sources of the project.
pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(routes::create_file))
        .routes(routes!(routes::get_file, routes::delete_file))
        .routes(routes!(routes::put_piece))
        .routes(routes!(routes::preview_file))
        .routes(routes!(routes::import_file))
}
