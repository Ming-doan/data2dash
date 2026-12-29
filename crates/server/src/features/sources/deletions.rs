use std::time::Duration;

use data2dash_protocol::sources::DeleteSourceSecret;
use uuid::Uuid;

use super::queries;
use crate::state::AppState;

const DELETE_SECRET_TIMEOUT: Duration = Duration::from_secs(10);

/// Best-effort single secret deletion RPC; clears `pending_secret_deletions` only when the runner
/// confirms deletion so offline or failed attempts stay queued.
pub async fn flush_one_deletion(
    state: &AppState,
    deletion_id: Uuid,
    runner_id: Uuid,
    source_id: Uuid,
) -> bool {
    let request = DeleteSourceSecret {
        idempotency_key: deletion_id,
        source_id,
    };
    let call = match state
        .runners
        .call(runner_id, request, DELETE_SECRET_TIMEOUT)
        .await
    {
        Ok(call) => call,
        Err(_) => return false,
    };
    if call.answer().await.is_err() {
        return false;
    }
    if let Err(error) = queries::remove_pending_deletion(&state.db, deletion_id).await {
        tracing::warn!(%error, %runner_id, %source_id, "failed to clear pending secret deletion");
        return false;
    }
    true
}

/// Flushes all queued secret deletions for `runner_id` upon runner reconnect.
pub async fn flush_pending_deletions(state: AppState, runner_id: Uuid) {
    let pending = match queries::list_pending_deletions(&state.db, runner_id).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, %runner_id, "failed to read pending secret deletions");
            return;
        }
    };
    for row in pending {
        if state.shutdown.is_cancelled() {
            break;
        }
        if !flush_one_deletion(&state, row.id, row.runner_id, row.source_id).await {
            // Stop flushing if the runner disconnected again; remaining rows stay queued.
            if state.runners.get(runner_id).is_none() {
                break;
            }
        }
    }
}
