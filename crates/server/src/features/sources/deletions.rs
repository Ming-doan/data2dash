use std::{collections::HashMap, time::Duration};

use data2dash_protocol::sources::DeleteSourceSecret;
use futures_util::future::join_all;
use uuid::Uuid;

use super::queries::{self, HeldSecret};
use crate::state::AppState;

const DELETE_SECRET_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the deletion of an account waits for its runners, all of them together.
const ACCOUNT_DELETION_TIMEOUT: Duration = Duration::from_secs(5);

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

/// Asks the runners to delete the passwords of an account that is deleted. The queue goes with
/// the account, so there is no later try.
///
/// Each runner gets one request after the other, to stay under its limit of open requests. The
/// runners are asked at the same time, so that a slow one does not hold up the others.
pub async fn delete_secrets_of_account(state: &AppState, secrets: Vec<HeldSecret>) {
    let mut by_runner: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for secret in secrets {
        state.sources.cancel(secret.source_id);
        by_runner
            .entry(secret.runner_id)
            .or_default()
            .push(secret.source_id);
    }
    let all = join_all(
        by_runner
            .into_iter()
            .map(|(runner_id, source_ids)| async move {
                for source_id in source_ids {
                    flush_one_deletion(state, Uuid::now_v7(), runner_id, source_id).await;
                }
            }),
    );
    if tokio::time::timeout(ACCOUNT_DELETION_TIMEOUT, all)
        .await
        .is_err()
    {
        tracing::warn!("runners did not delete all passwords of a deleted account in time");
    }
}
