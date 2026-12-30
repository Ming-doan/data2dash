use std::time::Duration;

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use data2dash_protocol::{
    CallError, Item,
    queries::{DEFAULT_PAGE_ROWS, DEFAULT_QUERY_MAX_BYTES, MAX_PAGE_ROWS, ReadRows, ResultHeader},
};
use serde_json::value::RawValue;
use uuid::Uuid;

use super::{
    queries,
    types::{ListRowsQuery, QueryColumnDto, QueryRowsPage, QueryRunState},
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::CurrentUser,
        projects::{ProjectPermission, require_project_access},
        sources::{project_runner, runner_owned_and_paired},
    },
    state::AppState,
};

const READ_PAGE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_QUERY_COLUMNS: usize = 1_000;
const MAX_HEADER_LINE_BYTES: usize = 1024 * 1024;
const MAX_ROW_LINE_BYTES: usize = DEFAULT_QUERY_MAX_BYTES as usize;
const MAX_TOTAL_PAGE_BYTES: usize = 12 * 1024 * 1024;

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

fn expired() -> ApiError {
    ApiError::new(StatusCode::GONE, "result_expired")
}

fn bad_runner_answer() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "runner_error")
}

/// Streams line 1 ([`ResultHeader`]) and up to `limit` JSON-array row lines from the runner
/// without ever holding a tree of parsed values or unbounded line buffers.
pub struct PageStream {
    limit: usize,
    unfinished: Vec<u8>,
    total_bytes: usize,
    columns: Option<Vec<QueryColumnDto>>,
    rows: Vec<Box<RawValue>>,
}

impl PageStream {
    pub fn new(limit: u32) -> Self {
        Self {
            limit: limit as usize,
            unfinished: Vec::new(),
            total_bytes: 0,
            columns: None,
            rows: Vec::new(),
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), ApiError> {
        self.total_bytes = self.total_bytes.saturating_add(chunk.len());
        if self.total_bytes > MAX_TOTAL_PAGE_BYTES {
            return Err(bad_runner_answer());
        }

        let mut rest = chunk;
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            self.extend(&rest[..end])?;
            self.finish_line()?;
            rest = &rest[end + 1..];
        }
        self.extend(rest)
    }

    pub fn finish(self) -> Result<(Vec<QueryColumnDto>, Vec<Box<RawValue>>), ApiError> {
        if !self.unfinished.is_empty() {
            return Err(bad_runner_answer());
        }
        let Some(columns) = self.columns else {
            return Err(bad_runner_answer());
        };
        Ok((columns, self.rows))
    }

    fn current_line_limit(&self) -> usize {
        if self.columns.is_none() {
            MAX_HEADER_LINE_BYTES
        } else {
            MAX_ROW_LINE_BYTES
        }
    }

    fn extend(&mut self, bytes: &[u8]) -> Result<(), ApiError> {
        let line_limit = self.current_line_limit();
        if self.unfinished.len().saturating_add(bytes.len()) > line_limit {
            return Err(bad_runner_answer());
        }
        self.unfinished.extend_from_slice(bytes);
        Ok(())
    }

    fn finish_line(&mut self) -> Result<(), ApiError> {
        if self.unfinished.is_empty() {
            return Err(bad_runner_answer());
        }
        if self.columns.is_none() {
            let header: ResultHeader =
                serde_json::from_slice(&self.unfinished).map_err(|_| bad_runner_answer())?;
            if header.columns.len() > MAX_QUERY_COLUMNS {
                return Err(bad_runner_answer());
            }
            self.unfinished.clear();
            self.columns = Some(header.columns.into_iter().map(Into::into).collect());
            return Ok(());
        }

        if self.rows.len() >= self.limit {
            return Err(bad_runner_answer());
        }
        let raw: Box<RawValue> =
            serde_json::from_slice(&self.unfinished).map_err(|_| bad_runner_answer())?;
        if !raw.get().starts_with('[') {
            return Err(bad_runner_answer());
        }
        self.unfinished.clear();
        self.rows.push(raw);
        Ok(())
    }
}

/// Streams one page of result rows for a running or succeeded query run.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/query-runs/{run_id}/rows",
    params(
        ("project_id" = Uuid, Path),
        ("run_id" = Uuid, Path),
        ("offset" = Option<u64>, Query),
        ("limit" = Option<u32>, Query),
    ),
    responses((status = OK, body = QueryRowsPage), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn get_query_run_rows(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, run_id)): Path<(Uuid, Uuid)>,
    query: Result<Query<ListRowsQuery>, QueryRejection>,
) -> Result<Json<QueryRowsPage>, ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::RunQueries,
    )
    .await?;

    let Query(params) =
        query.map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"))?;
    let offset = params.offset.unwrap_or(0);
    let limit = params
        .limit
        .unwrap_or(DEFAULT_PAGE_ROWS)
        .clamp(1, MAX_PAGE_ROWS);

    let run = queries::find_run(&state.db, access.project_id, run_id)
        .await?
        .ok_or_else(not_found)?;

    let run_state = QueryRunState::from_db(&run.state);
    if matches!(run_state, QueryRunState::Failed | QueryRunState::Cancelled) {
        return Err(expired());
    }

    let Some(runner_id) = run.runner_id else {
        return Err(expired());
    };
    let current_runner = project_runner(&state.db, access.project_id, access.owner_id).await?;
    if current_runner != Some(runner_id) {
        return Err(expired());
    }
    if !runner_owned_and_paired(&state.db, runner_id, access.owner_id).await? {
        return Err(expired());
    }
    if state.runners.get(runner_id).is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "runner_offline",
        ));
    }

    if run_state == QueryRunState::Waiting {
        return Ok(Json(QueryRowsPage {
            columns: Vec::new(),
            rows: Vec::new(),
            next_offset: Some(offset),
            rows_ready: 0,
            complete: false,
        }));
    }

    let _permit = state.query_runs.try_acquire_page_read()?;

    let call = match state
        .runners
        .call(
            runner_id,
            ReadRows {
                project_id: access.project_id,
                run_id,
                offset,
                limit,
            },
            READ_PAGE_TIMEOUT,
        )
        .await
    {
        Ok(call) => call,
        Err(err) => return Err(map_read_error(err)),
    };

    let mut stream = PageStream::new(limit);
    loop {
        match call.next().await {
            Ok(Some(Item::Data(chunk))) => {
                if let Err(err) = stream.push(&chunk) {
                    drop(call);
                    return Err(err);
                }
            }
            Ok(Some(Item::Event(_))) => {}
            Ok(None) => break,
            Err(err) => {
                drop(call);
                if !run_state.is_terminal() && is_result_not_found(&err) {
                    return Ok(Json(empty_open_page(offset)));
                }
                return Err(map_read_error(err));
            }
        }
    }

    let page = match call.answer().await {
        Ok(page) => page,
        Err(err) => {
            if !run_state.is_terminal() && is_result_not_found(&err) {
                return Ok(Json(empty_open_page(offset)));
            }
            return Err(map_read_error(err));
        }
    };

    let (columns, rows) = stream.finish()?;
    if page.count > limit || rows.len() != page.count as usize {
        return Err(bad_runner_answer());
    }

    Ok(Json(QueryRowsPage {
        columns,
        rows,
        next_offset: page.next_offset,
        rows_ready: page.ready,
        complete: page.complete,
    }))
}

fn empty_open_page(offset: u64) -> QueryRowsPage {
    QueryRowsPage {
        columns: Vec::new(),
        rows: Vec::new(),
        next_offset: Some(offset),
        rows_ready: 0,
        complete: false,
    }
}

fn is_result_not_found(err: &CallError) -> bool {
    matches!(err, CallError::Failed(failure) if failure.code == "result_not_found")
}

fn map_read_error(err: CallError) -> ApiError {
    if let CallError::Failed(ref failure) = err {
        match failure.code.as_str() {
            "result_expired" | "result_not_found" => return expired(),
            "invalid_argument" => return ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"),
            _ => {}
        }
    }
    ApiError::from(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIECE: usize = 256 * 1024;

    fn valid_header(cols: usize, name_len: usize) -> Vec<u8> {
        let col_name = "c".repeat(name_len);
        let columns: Vec<_> = (0..cols)
            .map(|i| {
                serde_json::json!({
                    "name": format!("{col_name}_{i}"),
                    "data_type": "text",
                    "canonical_type": "text"
                })
            })
            .collect();
        let mut line = serde_json::to_vec(&serde_json::json!({ "columns": columns })).unwrap();
        line.push(b'\n');
        line
    }

    #[test]
    fn page_stream_accepts_thousand_columns_with_long_names() {
        let header = valid_header(1_000, 128);
        let mut payload = header;
        payload.extend_from_slice(br#"["a","b"]"#);
        payload.push(b'\n');

        let mut stream = PageStream::new(10);
        for chunk in payload.chunks(PIECE) {
            stream.push(chunk).unwrap();
        }
        let (cols, rows) = stream.finish().unwrap();
        assert_eq!(cols.len(), 1_000);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get(), r#"["a","b"]"#);
    }

    #[test]
    fn page_stream_rejects_hostile_inputs_with_bounded_memory() {
        // 1. Endless header line (> 1 MiB).
        let mut stream = PageStream::new(10);
        let piece = vec![b'a'; PIECE];
        for _ in 0..4 {
            stream.push(&piece).unwrap();
        }
        assert!(stream.push(&piece).is_err());
        assert!(stream.unfinished.len() <= MAX_HEADER_LINE_BYTES);

        // 2. Endless row line (> 10 MiB).
        let mut stream = PageStream::new(10);
        stream.push(&valid_header(1, 1)).unwrap();
        let mut pushed = 0;
        let mut failed = false;
        while pushed < MAX_ROW_LINE_BYTES + PIECE {
            if stream.push(&piece).is_err() {
                failed = true;
                break;
            }
            pushed += PIECE;
        }
        assert!(failed);
        assert!(stream.unfinished.len() <= MAX_ROW_LINE_BYTES);

        // 3. No line end.
        let mut stream = PageStream::new(10);
        stream.push(&valid_header(1, 1)).unwrap();
        stream.push(b"[1]").unwrap();
        assert!(stream.finish().is_err());

        // 4. 100 MiB total across lines.
        let mut stream = PageStream::new(500);
        stream.push(&valid_header(1, 1)).unwrap();
        let mut row_chunk = vec![b'['];
        row_chunk.extend(std::iter::repeat_n(b'1', 1024));
        row_chunk.extend_from_slice(b"]\n");
        let mut total_pushed = 0;
        let mut capped = false;
        while total_pushed < 100 * 1024 * 1024 {
            if stream.push(&row_chunk).is_err() {
                capped = true;
                break;
            }
            total_pushed += row_chunk.len();
        }
        assert!(capped);
        assert!(stream.total_bytes <= MAX_TOTAL_PAGE_BYTES + row_chunk.len());

        // 5. Wrong JSON (not valid JSON, and JSON object instead of array).
        for bad_row in [&b"{not json}\n"[..], &b"{\"a\":1}\n"[..], &b"123\n"[..]] {
            let mut stream = PageStream::new(10);
            stream.push(&valid_header(1, 1)).unwrap();
            assert!(stream.push(bad_row).is_err());
        }

        // 6. More rows than asked.
        let mut stream = PageStream::new(2);
        stream.push(&valid_header(1, 1)).unwrap();
        stream.push(b"[1]\n[2]\n").unwrap();
        assert!(stream.push(b"[3]\n").is_err());

        // 7. Wrong header (missing columns, invalid JSON, > 1000 columns).
        for bad_header in [&b"{}\n"[..], &b"[1]\n"[..], &valid_header(1_001, 1)] {
            let mut stream = PageStream::new(10);
            assert!(stream.push(bad_header).is_err());
        }
    }
}
