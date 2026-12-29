use std::time::Duration;

use axum::{
    Json,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use data2dash_protocol::{
    Call, CallError, Item, Request,
    files::{
        CreateFile, DeleteFile, FileState, GetFile, ImportFile, MAX_PREVIEW_BYTES, PIECE_BYTES,
        Preview, PreviewFile, PutPiece,
    },
};
use futures_util::StreamExt;
use uuid::Uuid;

use super::types::{CreateFileInput, FileDetail, ReadFileInput};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
        sources::require_project_runner,
    },
    state::AppState,
};

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// A piece of 8 MiB over a slow line.
const PIECE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CHECKSUM_HEADER: &str = "x-piece-sha256";

fn map_call_error(error: CallError) -> ApiError {
    if let CallError::Failed(ref failure) = error {
        let (status, code) = match failure.code.as_str() {
            "file_not_found" => return ApiError::from_status(StatusCode::NOT_FOUND),
            "file_name_invalid" => (StatusCode::BAD_REQUEST, "file_name_invalid"),
            "unsupported_format" => (StatusCode::BAD_REQUEST, "unsupported_format"),
            "file_empty" => (StatusCode::BAD_REQUEST, "file_empty"),
            "file_too_large" => (StatusCode::PAYLOAD_TOO_LARGE, "file_too_large"),
            "piece_invalid" => (StatusCode::BAD_REQUEST, "piece_invalid"),
            "piece_checksum_mismatch" => (StatusCode::BAD_REQUEST, "piece_checksum_mismatch"),
            "too_many_uploads" => (StatusCode::CONFLICT, "too_many_uploads"),
            "upload_incomplete" => (StatusCode::CONFLICT, "upload_incomplete"),
            "file_busy" => (StatusCode::CONFLICT, "file_busy"),
            "file_in_use" => (StatusCode::CONFLICT, "file_in_use"),
            _ => return ApiError::from(error),
        };
        return ApiError::new(status, code);
    }
    ApiError::from(error)
}

/// Checks that the user may change the sources of the project, and finds its runner.
async fn runner(state: &AppState, user: &CurrentUser, project_id: Uuid) -> Result<Uuid, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    require_project_runner(state, access.project_id, access.owner_id).await
}

async fn call<R: Request>(
    state: &AppState,
    runner_id: Uuid,
    request: R,
    timeout: Duration,
) -> Result<Call<R>, ApiError> {
    state
        .runners
        .call(runner_id, request, timeout)
        .await
        .map_err(map_call_error)
}

async fn answer<R: Request>(
    state: &AppState,
    runner_id: Uuid,
    request: R,
) -> Result<R::Answer, ApiError> {
    call(state, runner_id, request, RPC_TIMEOUT)
        .await?
        .answer()
        .await
        .map_err(map_call_error)
}

/// Starts an upload, or continues the unfinished one of the file with the same name and size. The
/// answer says which pieces the runner has.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/files",
    params(("project_id" = Uuid, Path)),
    request_body = CreateFileInput,
    responses((status = OK, body = FileState), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_file(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(project_id): Path<Uuid>,
    Json(body): Json<CreateFileInput>,
) -> Result<Json<FileState>, ApiError> {
    let runner_id = runner(&state, &user, project_id).await?;
    let request = CreateFile {
        idempotency_key: Uuid::now_v7(),
        project_id,
        name: body.name,
        size: body.size,
    };
    Ok(Json(answer(&state, runner_id, request).await?))
}

/// The state of a file, with its preview when there is one.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/files/{file_id}",
    params(("project_id" = Uuid, Path), ("file_id" = Uuid, Path)),
    responses((status = OK, body = FileDetail), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_file(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, file_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<FileDetail>, ApiError> {
    let runner_id = runner(&state, &user, project_id).await?;
    let request = GetFile {
        project_id,
        file_id,
    };
    let call = call(&state, runner_id, request, RPC_TIMEOUT).await?;
    let mut json = Vec::new();
    // The request has no events.
    while let Some(Item::Data(data)) = call.next().await.map_err(map_call_error)? {
        if json.len() + data.len() > MAX_PREVIEW_BYTES {
            return Err(map_call_error(CallError::InvalidAnswer));
        }
        json.extend_from_slice(&data);
    }
    let file = call.answer().await.map_err(map_call_error)?;
    let preview = if json.is_empty() {
        None
    } else {
        let preview: Preview =
            serde_json::from_slice(&json).map_err(|_| map_call_error(CallError::InvalidAnswer))?;
        Some(preview)
    };
    Ok(Json(FileDetail { file, preview }))
}

/// Stores one piece of an upload. The server passes it to the runner while it arrives.
#[utoipa::path(
    put,
    path = "/api/v1/projects/{project_id}/files/{file_id}/pieces/{index}",
    params(
        ("project_id" = Uuid, Path),
        ("file_id" = Uuid, Path),
        ("index" = u32, Path, description = "Counted from 0"),
        ("x-piece-sha256" = String, Header, description = "SHA-256 of the piece in lower case hexadecimal"),
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn put_piece(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, file_id, index)): Path<(Uuid, Uuid, u32)>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let runner_id = runner(&state, &user, project_id).await?;
    let sha256 = headers
        .get(CHECKSUM_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.len() == 64)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "piece_checksum_mismatch"))?;
    let request = PutPiece {
        project_id,
        file_id,
        index,
        sha256: sha256.to_owned(),
    };
    let call = call(&state, runner_id, request, PIECE_TIMEOUT).await?;
    let mut body = body.into_data_stream();
    let mut length = 0;
    while let Some(data) = body.next().await {
        // Dropping the call cancels it, so the runner keeps nothing of a piece that was cut.
        let data = data.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "piece_invalid"))?;
        length += data.len() as u64;
        if length > PIECE_BYTES {
            return Err(ApiError::from_status(StatusCode::PAYLOAD_TOO_LARGE));
        }
        // The runner answered already when it takes no more. The answer says why.
        if call.send(data).await.is_err() {
            break;
        }
    }
    let _ = call.end_input().await;
    call.answer().await.map_err(map_call_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Starts to detect the tables of a file, or to read it as the body says. `get_file` tells when it
/// is done.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/files/{file_id}/preview",
    params(("project_id" = Uuid, Path), ("file_id" = Uuid, Path)),
    request_body = ReadFileInput,
    responses((status = ACCEPTED, body = FileState), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn preview_file(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, file_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<ReadFileInput>,
) -> Result<(StatusCode, Json<FileState>), ApiError> {
    let runner_id = runner(&state, &user, project_id).await?;
    let request = PreviewFile {
        idempotency_key: Uuid::now_v7(),
        project_id,
        file_id,
        options: body.options,
        replaces: body.replaces,
    };
    let file = answer(&state, runner_id, request).await?;
    Ok((StatusCode::ACCEPTED, Json(file)))
}

/// Starts to convert a file into the tables that queries read. A source can use the file when its
/// status is `ready`.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/files/{file_id}/import",
    params(("project_id" = Uuid, Path), ("file_id" = Uuid, Path)),
    request_body = ReadFileInput,
    responses((status = ACCEPTED, body = FileState), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn import_file(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, file_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<ReadFileInput>,
) -> Result<(StatusCode, Json<FileState>), ApiError> {
    let runner_id = runner(&state, &user, project_id).await?;
    let request = ImportFile {
        idempotency_key: Uuid::now_v7(),
        project_id,
        file_id,
        options: body.options,
        replaces: body.replaces,
    };
    let file = answer(&state, runner_id, request).await?;
    Ok((StatusCode::ACCEPTED, Json(file)))
}

/// Removes a file that no source uses, for example an upload that the user stopped.
#[utoipa::path(
    delete,
    path = "/api/v1/projects/{project_id}/files/{file_id}",
    params(("project_id" = Uuid, Path), ("file_id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn delete_file(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, file_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let runner_id = runner(&state, &user, project_id).await?;
    let request = DeleteFile {
        idempotency_key: Uuid::now_v7(),
        project_id,
        file_id,
    };
    answer(&state, runner_id, request).await?;
    Ok(StatusCode::NO_CONTENT)
}
