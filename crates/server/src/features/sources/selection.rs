//! Which tables of a source the catalog lists. A refresh keeps the choice. This limits what is
//! listed, not what the database login can read.

use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use data2dash_protocol::sources::DiscoveredTable;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
    },
    state::AppState,
};

/// Stored with the source, by name, because a refresh can give tables new IDs.
#[derive(Default, Serialize, Deserialize)]
pub struct TableSelection {
    /// Schemas with all their tables, also the ones that are added later.
    schemas: HashSet<(String, String)>,
    tables: HashSet<(String, String, String)>,
}

impl TableSelection {
    pub fn includes(&self, table: &DiscoveredTable) -> bool {
        let schema = (table.database_name.clone(), table.schema_name.clone());
        self.schemas.contains(&schema)
            || self
                .tables
                .contains(&(schema.0, schema.1, table.name.clone()))
    }
}

#[derive(Serialize, ToSchema)]
pub struct SelectionSchema {
    pub id: Uuid,
    pub database_name: String,
    pub schema_name: String,
}

#[derive(Serialize, ToSchema)]
pub struct SelectionTable {
    pub id: Uuid,
    pub schema_id: Uuid,
    pub name: String,
    pub kind: String,
}

/// Every listed table of a source, in one short answer.
#[derive(Serialize, ToSchema)]
pub struct SelectionChoices {
    pub schemas: Vec<SelectionSchema>,
    pub tables: Vec<SelectionTable>,
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateSelection {
    /// Schemas to list with all their tables, also the ones that are added later.
    #[serde(default)]
    pub schema_ids: Vec<Uuid>,
    /// Tables to list from the other schemas.
    #[serde(default)]
    pub table_ids: Vec<Uuid>,
}

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

async fn require_manager(
    state: &AppState,
    user: &CurrentUser,
    project_id: Uuid,
    source_id: Uuid,
) -> Result<(), ApiError> {
    require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    super::queries::find_source(&state.db, project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    Ok(())
}

/// Lists the schemas and tables that the user can choose from.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/selection",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    responses((status = OK, body = SelectionChoices), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_selection(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<SelectionChoices>, ApiError> {
    require_manager(&state, &user, project_id, source_id).await?;
    let schemas = sqlx::query_as!(
        SelectionSchema,
        "SELECT id, database_name, schema_name
         FROM catalog_schemas
         WHERE source_id = $1
         ORDER BY database_name, schema_name",
        source_id
    )
    .fetch_all(&state.db)
    .await?;
    let tables = sqlx::query_as!(
        SelectionTable,
        "SELECT id, schema_id, name, kind
         FROM catalog_tables
         WHERE source_id = $1
         ORDER BY schema_id, name",
        source_id
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(SelectionChoices { schemas, tables }))
}

/// Lists only the chosen tables, now and after every refresh.
#[utoipa::path(
    put,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/selection",
    params(("project_id" = Uuid, Path), ("source_id" = Uuid, Path)),
    request_body = UpdateSelection,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn put_selection(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateSelection>,
) -> Result<StatusCode, ApiError> {
    require_manager(&state, &user, project_id, source_id).await?;
    store(&state.db, source_id, &body).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn store(db: &PgPool, source_id: Uuid, chosen: &UpdateSelection) -> Result<(), ApiError> {
    let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "selection_invalid");
    let mut tx = db.begin().await?;
    // The lock keeps a refresh from writing the catalog at the same time.
    let status = sqlx::query_scalar!(
        "SELECT discovery_status FROM sources WHERE id = $1 FOR UPDATE",
        source_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if status != "succeeded" {
        return Err(ApiError::new(StatusCode::CONFLICT, "source_not_ready"));
    }

    let schemas = sqlx::query!(
        "SELECT database_name, schema_name
         FROM catalog_schemas
         WHERE source_id = $1 AND id = ANY($2::uuid[])",
        source_id,
        &chosen.schema_ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let tables = sqlx::query!(
        "SELECT s.database_name, s.schema_name, t.name
         FROM catalog_tables t
         JOIN catalog_schemas s ON s.id = t.schema_id
         WHERE t.source_id = $1 AND t.id = ANY($2::uuid[])",
        source_id,
        &chosen.table_ids
    )
    .fetch_all(&mut *tx)
    .await?;
    // An ID that is not there means that the list changed since the user saw it.
    if schemas.len() != chosen.schema_ids.len()
        || tables.len() != chosen.table_ids.len()
        || (schemas.is_empty() && tables.is_empty())
    {
        return Err(invalid());
    }

    let selection = TableSelection {
        schemas: schemas
            .into_iter()
            .map(|row| (row.database_name, row.schema_name))
            .collect(),
        tables: tables
            .into_iter()
            .map(|row| (row.database_name, row.schema_name, row.name))
            .collect(),
    };
    let selection = serde_json::to_value(selection)
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;
    sqlx::query!(
        "UPDATE sources SET table_selection = $2, updated_at = now() WHERE id = $1",
        source_id,
        selection
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM catalog_tables
         WHERE source_id = $1
           AND NOT (schema_id = ANY($2::uuid[]) OR id = ANY($3::uuid[]))",
        source_id,
        &chosen.schema_ids,
        &chosen.table_ids
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM catalog_schemas s
         WHERE s.source_id = $1
           AND NOT (s.id = ANY($2::uuid[]))
           AND NOT EXISTS (SELECT FROM catalog_tables t WHERE t.schema_id = s.id)",
        source_id,
        &chosen.schema_ids
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
