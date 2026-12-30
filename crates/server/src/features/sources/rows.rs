//! One page of the rows of a table. The server asks the runner and passes the bytes on. It does not
//! read the rows, keep them or log them.

use std::time::Duration;

use axum::{
    Json,
    body::Body,
    extract::{Path, State},
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use data2dash_protocol::{
    CallError, Item,
    preview::{
        CURSOR_INVALID, MAX_CURSOR_BYTES, MAX_PAGE_REPLY_BYTES, Page, PageSort, PreviewRows,
        SORT_NOT_ALLOWED,
    },
};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use super::queries::{self, CatalogTableRow, SourceRow};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
    },
    state::AppState,
};

/// Longer than the time limit of a connector, so that the runner can say what happened.
const ROWS_TIMEOUT: Duration = Duration::from_secs(40);

#[derive(Deserialize, ToSchema)]
pub(super) struct RowsRequest {
    sort: Option<RowsSort>,
    /// `next` of the page before. Without it the answer is the first page.
    cursor: Option<String>,
}

#[derive(Deserialize, ToSchema)]
struct RowsSort {
    /// A column of the table with an index.
    column_id: Uuid,
    direction: RowsSortDirection,
}

#[derive(Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "lowercase")]
enum RowsSortDirection {
    Asc,
    Desc,
}

/// Reads one page of rows. A POST, because the page marker holds values of a row, and those must
/// not be in an address.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows",
    params(
        ("project_id" = Uuid, Path),
        ("source_id" = Uuid, Path),
        ("table_id" = Uuid, Path),
    ),
    request_body = RowsRequest,
    responses((status = OK, body = Page), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn preview_rows(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, source_id, table_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(body): Json<RowsRequest>,
) -> Result<Response, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::BrowseSources,
    )
    .await?;
    let not_found = || ApiError::from_status(StatusCode::NOT_FOUND);
    let source = queries::find_source(&state.db, access.project_id, source_id)
        .await?
        .ok_or_else(not_found)?;
    let table = queries::find_table(&state.db, source.id, table_id)
        .await?
        .ok_or_else(not_found)?;
    if body
        .cursor
        .as_ref()
        .is_some_and(|cursor| cursor.len() > MAX_CURSOR_BYTES)
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, CURSOR_INVALID));
    }
    let sort = match body.sort {
        Some(sort) => Some(indexed_column(&state, &source, &table, sort).await?),
        None => None,
    };
    if !queries::runner_owned_and_paired(&state.db, source.runner_id, access.owner_id).await? {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }

    let request = PreviewRows {
        project_id: access.project_id,
        source_id: source.id,
        kind: source.kind,
        config: source.config,
        database_name: table.database_name,
        schema_name: table.schema_name,
        table_name: table.name,
        sort,
        cursor: body.cursor,
    };
    let page = ask_runner(&state, source.runner_id, request).await?;
    Ok(([(CONTENT_TYPE, "application/json")], Body::from(page)).into_response())
}

async fn indexed_column(
    state: &AppState,
    source: &SourceRow,
    table: &CatalogTableRow,
    sort: RowsSort,
) -> Result<PageSort, ApiError> {
    let column = queries::list_columns(&state.db, source.id, table.id)
        .await?
        .into_iter()
        .find(|column| column.id == sort.column_id && column.is_indexed)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, SORT_NOT_ALLOWED))?;
    Ok(PageSort {
        column: column.name,
        descending: sort.direction == RowsSortDirection::Desc,
    })
}

async fn ask_runner(
    state: &AppState,
    runner_id: Uuid,
    request: PreviewRows,
) -> Result<Vec<u8>, ApiError> {
    let call = state
        .runners
        .call(runner_id, request, ROWS_TIMEOUT)
        .await
        .map_err(rows_error)?;
    let mut page = Vec::new();
    // The request has no events.
    while let Some(Item::Data(data)) = call.next().await.map_err(rows_error)? {
        if page.len() + data.len() > MAX_PAGE_REPLY_BYTES {
            return Err(rows_error(CallError::InvalidAnswer));
        }
        page.extend_from_slice(&data);
    }
    call.answer().await.map_err(rows_error)?;
    if page.is_empty() {
        return Err(rows_error(CallError::InvalidAnswer));
    }
    Ok(page)
}

fn rows_error(error: CallError) -> ApiError {
    let CallError::Failed(failure) = &error else {
        return ApiError::from(error);
    };
    let (status, code) = match failure.code.as_str() {
        // A login without the right to a table often cannot tell it from one that is gone.
        "table_not_found" | "database_not_found" => (StatusCode::CONFLICT, "preview_table_gone"),
        "permission_denied" => (StatusCode::FORBIDDEN, "preview_no_right"),
        "query_timeout" => (StatusCode::GATEWAY_TIMEOUT, "preview_timeout"),
        "network_unreachable" | "dns_failed" => (StatusCode::BAD_GATEWAY, "preview_unreachable"),
        "authentication_failed" => (StatusCode::BAD_GATEWAY, "preview_login_failed"),
        "tls_error" => (StatusCode::BAD_GATEWAY, "preview_tls_failed"),
        "corrupted_file" | "path_not_allowed" => {
            (StatusCode::BAD_GATEWAY, "preview_file_unreadable")
        }
        "catalog_too_large" => (StatusCode::BAD_GATEWAY, "preview_row_too_large"),
        CURSOR_INVALID => (StatusCode::BAD_REQUEST, CURSOR_INVALID),
        SORT_NOT_ALLOWED => (StatusCode::BAD_REQUEST, SORT_NOT_ALLOWED),
        "missing_secret" | "source_secret_required" => {
            (StatusCode::BAD_REQUEST, "source_secret_required")
        }
        "secret_decryption_failed" => (StatusCode::BAD_REQUEST, "secret_decryption_failed"),
        "source_deleted" => return ApiError::from_status(StatusCode::NOT_FOUND),
        "internal"
        | "invalid_config"
        | "source_config_invalid"
        | "connector_not_found"
        | "unsupported"
        | "syntax_error"
        | "read_only_violation"
        | "cancelled"
        | "invalid_catalog" => (StatusCode::BAD_GATEWAY, "preview_failed"),
        _ => return ApiError::from(error),
    };
    ApiError::new(status, code)
}
