use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use data2dash_protocol::{
    CallError, Item,
    sources::{DiscoverProgress, DiscoverSource, DiscoveredTable},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    queries,
    types::{DiscoveryStatus, SourceDiscoveryEvent},
};
use crate::{error::ApiError, state::AppState};

const DISCOVER_TIMEOUT: Duration = Duration::from_secs(600);
const LIVE_PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const MAX_DISCOVERED_TABLES: usize = 20_000;
const MAX_DISCOVERED_COLUMNS: usize = 500_000;

/// Tracks active background schema discovery jobs so deleting or refreshing a source cancels the
/// previous run cleanly.
#[derive(Clone, Default)]
pub struct Sources {
    jobs: Arc<Mutex<HashMap<Uuid, (Uuid, CancellationToken)>>>,
}

impl Sources {
    pub fn cancel(&self, source_id: Uuid) {
        if let Some((_, cancel)) = self.lock().remove(&source_id) {
            cancel.cancel();
        }
    }

    fn register(&self, source_id: Uuid) -> (Uuid, CancellationToken) {
        let job_id = Uuid::now_v7();
        let cancel = CancellationToken::new();
        let mut jobs = self.lock();
        if let Some((_, prev)) = jobs.insert(source_id, (job_id, cancel.clone())) {
            prev.cancel();
        }
        (job_id, cancel)
    }

    fn finish(&self, source_id: Uuid, job_id: Uuid) -> bool {
        let mut jobs = self.lock();
        let is_current = jobs.get(&source_id).is_some_and(|(id, _)| *id == job_id);
        if is_current {
            jobs.remove(&source_id);
        }
        is_current
    }

    fn is_current(&self, source_id: Uuid, job_id: Uuid) -> bool {
        self.lock()
            .get(&source_id)
            .is_some_and(|(id, _)| *id == job_id)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, (Uuid, CancellationToken)>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct DiscoveryJobInput {
    pub account_id: Uuid,
    pub project_id: Uuid,
    pub source_id: Uuid,
    pub runner_id: Uuid,
    pub kind: String,
    pub config: Value,
}

pub async fn start_discovery(
    state: &AppState,
    input: DiscoveryJobInput,
) -> Result<(), sqlx::Error> {
    let (job_id, cancel) = state.sources.register(input.source_id);
    queries::mark_discovery_running(&state.db, input.source_id).await?;
    state.live.publish(
        input.account_id,
        &SourceDiscoveryEvent {
            project_id: input.project_id,
            source_id: input.source_id,
            status: DiscoveryStatus::Running,
            tables_discovered: 0,
            error_code: None,
        },
    );

    let bg_state = state.clone();
    state.connections.spawn(async move {
        run_discovery(bg_state, input, job_id, cancel).await;
    });
    Ok(())
}

async fn run_discovery(
    state: AppState,
    input: DiscoveryJobInput,
    job_id: Uuid,
    cancel: CancellationToken,
) {
    let result = tokio::select! {
        res = execute_discovery(&state, &input) => Some(res),
        () = cancel.cancelled() => None,
        () = state.shutdown.cancelled() => None,
    };

    let Some(result) = result else {
        state.sources.finish(input.source_id, job_id);
        return;
    };

    let still_current = state.sources.finish(input.source_id, job_id);
    if !still_current {
        return;
    }

    match result {
        Ok((tables, warnings)) => {
            match queries::upsert_catalog(&state.db, input.source_id, &tables, &warnings).await {
                Ok(true) => {
                    state.live.publish(
                        input.account_id,
                        &SourceDiscoveryEvent {
                            project_id: input.project_id,
                            source_id: input.source_id,
                            status: DiscoveryStatus::Succeeded,
                            tables_discovered: tables.len() as u64,
                            error_code: None,
                        },
                    );
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(%error, source_id = %input.source_id, "catalog upsert failed");
                    mark_failed(&state, &input, "internal_error", tables.len() as u64).await;
                }
            }
        }
        Err((error_code, count)) => {
            if state.sources.is_current(input.source_id, job_id) || !cancel.is_cancelled() {
                mark_failed(&state, &input, &error_code, count).await;
            }
        }
    }
}

async fn mark_failed(state: &AppState, input: &DiscoveryJobInput, code: &str, count: u64) {
    if let Err(error) = queries::mark_discovery_failed(&state.db, input.source_id, code).await {
        tracing::warn!(%error, source_id = %input.source_id, "failed to record discovery failure");
    }
    state.live.publish(
        input.account_id,
        &SourceDiscoveryEvent {
            project_id: input.project_id,
            source_id: input.source_id,
            status: DiscoveryStatus::Failed,
            tables_discovered: count,
            error_code: Some(code.to_owned()),
        },
    );
}

async fn execute_discovery(
    state: &AppState,
    input: &DiscoveryJobInput,
) -> Result<
    (
        Vec<DiscoveredTable>,
        Vec<data2dash_protocol::sources::SourceWarning>,
    ),
    (String, u64),
> {
    let request = DiscoverSource {
        project_id: input.project_id,
        source_id: input.source_id,
        kind: input.kind.clone(),
        config: input.config.clone(),
    };
    let call = state
        .runners
        .call(input.runner_id, request, DISCOVER_TIMEOUT)
        .await
        .map_err(|err| (call_error_code(&err), 0))?;

    let mut ndjson_buf = Vec::new();
    let mut tables = Vec::new();
    let mut total_columns = 0usize;
    let mut last_live_at = Instant::now() - LIVE_PROGRESS_INTERVAL;

    loop {
        match call.next().await {
            Ok(Some(Item::Data(chunk))) => {
                ndjson_buf.extend_from_slice(&chunk);
                drain_ndjson_lines(&mut ndjson_buf, &mut tables, &mut total_columns)
                    .map_err(|code| (code, tables.len() as u64))?;
            }
            Ok(Some(Item::Event(DiscoverProgress { tables_discovered }))) => {
                if last_live_at.elapsed() >= LIVE_PROGRESS_INTERVAL {
                    state.live.publish(
                        input.account_id,
                        &SourceDiscoveryEvent {
                            project_id: input.project_id,
                            source_id: input.source_id,
                            status: DiscoveryStatus::Running,
                            tables_discovered,
                            error_code: None,
                        },
                    );
                    last_live_at = Instant::now();
                }
            }
            Ok(None) => break,
            Err(err) => return Err((call_error_code(&err), tables.len() as u64)),
        }
    }

    if !ndjson_buf.is_empty() {
        parse_ndjson_line(&ndjson_buf, &mut tables, &mut total_columns)
            .map_err(|code| (code, tables.len() as u64))?;
    }

    let summary = call
        .answer()
        .await
        .map_err(|err| (call_error_code(&err), tables.len() as u64))?;

    Ok((tables, summary.warnings))
}

fn drain_ndjson_lines(
    buf: &mut Vec<u8>,
    tables: &mut Vec<DiscoveredTable>,
    total_columns: &mut usize,
) -> Result<(), String> {
    let mut start = 0usize;
    while let Some(rel_nl) = buf[start..].iter().position(|b| *b == b'\n') {
        let end = start + rel_nl;
        let line = &buf[start..end];
        if !line.is_empty() {
            parse_ndjson_line(line, tables, total_columns)?;
        }
        start = end + 1;
    }
    if start > 0 {
        buf.drain(..start);
    }
    Ok(())
}

fn parse_ndjson_line(
    line: &[u8],
    tables: &mut Vec<DiscoveredTable>,
    total_columns: &mut usize,
) -> Result<(), String> {
    let table: DiscoveredTable =
        serde_json::from_slice(line).map_err(|_| "invalid_catalog".to_owned())?;
    if tables.len() >= MAX_DISCOVERED_TABLES {
        return Err("too_many_tables".to_owned());
    }
    *total_columns = total_columns.saturating_add(table.columns.len());
    if *total_columns > MAX_DISCOVERED_COLUMNS {
        return Err("too_many_columns".to_owned());
    }
    tables.push(table);
    Ok(())
}

fn call_error_code(error: &CallError) -> String {
    if let CallError::Failed(failure) = error {
        match failure.code.as_str() {
            "connector_not_found" | "source_config_invalid" => return failure.code.clone(),
            _ => {}
        }
    }
    ApiError::from(error.clone()).code().to_owned()
}
