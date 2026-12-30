//! Search for tables and columns by name, over all sources of a project.

use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries;
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
    },
    state::AppState,
};

const MAX_MATCHES: usize = 200;
const MAX_SEARCH_CHARS: usize = 200;

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    search: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct CatalogSearch {
    /// Tables first, then columns.
    matches: Vec<CatalogMatch>,
    /// There are more matches than these.
    more: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct CatalogMatch {
    pub source_id: Uuid,
    pub schema_id: Uuid,
    pub database_name: String,
    pub schema_name: String,
    pub table_id: Uuid,
    pub table_name: String,
    pub table_kind: String,
    /// The column that matched. Without it the name of the table matched.
    #[schema(required)]
    pub column_id: Option<Uuid>,
    #[schema(required)]
    pub column_name: Option<String>,
}

/// Finds tables and columns whose name holds the text, without loading the tree.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/catalog-search",
    params(("project_id" = Uuid, Path), ("search" = String, Query)),
    responses((status = OK, body = CatalogSearch), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn search_catalog(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<CatalogSearch>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let text: String = query.search.trim().chars().take(MAX_SEARCH_CHARS).collect();
    let mut matches = if text.is_empty() {
        Vec::new()
    } else {
        let limit = MAX_MATCHES as i64 + 1;
        queries::search_catalog(&state.db, access.project_id, &text, limit).await?
    };
    let more = matches.len() > MAX_MATCHES;
    matches.truncate(MAX_MATCHES);
    Ok(Json(CatalogSearch { matches, more }))
}
