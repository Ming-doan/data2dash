//! Runner-enforced NDJSON row collector, column schema inference, and chunked binary streaming.

use bytes::Bytes;
use data2dash_protocol::{
    scripts::{ScriptColumn, ScriptErrorCode},
    sources::CanonicalType,
};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use super::error::ScriptError;

const STREAM_CHUNK_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowPush {
    Accepted,
    Truncated,
}

struct ColumnState {
    name: String,
    canonical_type: CanonicalType,
    nullable: bool,
}

/// Validates returned JSON rows, enforces `max_rows` and `max_bytes` independently of Deno, infers
/// column types, and streams NDJSON batches over `rows_tx`.
pub struct RowCollector {
    max_rows: usize,
    max_bytes: usize,
    row_count: u64,
    result_bytes: u64,
    truncated: bool,
    columns: Vec<ColumnState>,
    buffer: Vec<u8>,
    rows_tx: mpsc::Sender<Bytes>,
}

impl RowCollector {
    #[must_use]
    pub fn new(max_rows: usize, max_bytes: usize, rows_tx: mpsc::Sender<Bytes>) -> Self {
        Self {
            max_rows,
            max_bytes,
            row_count: 0,
            result_bytes: 0,
            truncated: false,
            columns: Vec::new(),
            buffer: Vec::with_capacity(64 * 1024),
            rows_tx,
        }
    }

    pub fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    pub async fn push_value(&mut self, value: Value) -> Result<RowPush, ScriptError> {
        let Value::Object(map) = value else {
            return Err(ScriptError::new(
                ScriptErrorCode::InvalidReturn,
                "each returned row must be a JSON object",
            ));
        };
        self.push_map(map).await
    }

    pub async fn push_map(&mut self, map: Map<String, Value>) -> Result<RowPush, ScriptError> {
        if self.truncated || self.row_count >= self.max_rows as u64 {
            self.truncated = true;
            return Ok(RowPush::Truncated);
        }

        let mut line = serde_json::to_vec(&map).map_err(|_| {
            ScriptError::new(
                ScriptErrorCode::InvalidReturn,
                "returned row is not JSON serializable",
            )
        })?;
        line.push(b'\n');

        if self.result_bytes + line.len() as u64 > self.max_bytes as u64 {
            self.truncated = true;
            return Ok(RowPush::Truncated);
        }

        self.observe_columns(&map);
        self.row_count += 1;
        self.result_bytes += line.len() as u64;

        if !self.buffer.is_empty() && self.buffer.len() + line.len() > STREAM_CHUNK_BYTES {
            self.flush().await?;
        }
        if line.len() > STREAM_CHUNK_BYTES {
            self.rows_tx
                .send(Bytes::from(line))
                .await
                .map_err(|_| ScriptError::new(ScriptErrorCode::Cancelled, "script cancelled"))?;
        } else {
            self.buffer.extend_from_slice(&line);
        }

        Ok(RowPush::Accepted)
    }

    pub async fn finish(mut self) -> Result<(Vec<ScriptColumn>, u64, u64, bool), ScriptError> {
        self.flush().await?;
        let columns = self
            .columns
            .into_iter()
            .map(|c| ScriptColumn {
                name: c.name,
                canonical_type: c.canonical_type,
                nullable: c.nullable,
            })
            .collect();
        Ok((columns, self.row_count, self.result_bytes, self.truncated))
    }

    async fn flush(&mut self) -> Result<(), ScriptError> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::take(&mut self.buffer));
        self.rows_tx
            .send(chunk)
            .await
            .map_err(|_| ScriptError::new(ScriptErrorCode::Cancelled, "script cancelled"))
    }

    fn observe_columns(&mut self, map: &Map<String, Value>) {
        let is_first_row = self.row_count == 0;
        for col in &mut self.columns {
            match map.get(&col.name) {
                None | Some(Value::Null) => col.nullable = true,
                Some(val) => col.canonical_type = merge_type(col.canonical_type, infer_type(val)),
            }
        }
        for (key, val) in map {
            if !self.columns.iter().any(|c| c.name == *key) {
                let inferred = infer_type(val);
                let nullable = !is_first_row || matches!(val, Value::Null);
                self.columns.push(ColumnState {
                    name: key.clone(),
                    canonical_type: inferred,
                    nullable,
                });
            }
        }
    }
}

fn infer_type(value: &Value) -> CanonicalType {
    match value {
        Value::Null => CanonicalType::Unknown,
        Value::Bool(_) => CanonicalType::Boolean,
        Value::Number(n) => {
            if n.is_i64() {
                CanonicalType::Int64
            } else if n.is_u64() {
                CanonicalType::Uint64
            } else {
                CanonicalType::Float64
            }
        }
        Value::String(_) => CanonicalType::Text,
        Value::Array(_) => CanonicalType::Array,
        Value::Object(_) => CanonicalType::Json,
    }
}

fn merge_type(existing: CanonicalType, next: CanonicalType) -> CanonicalType {
    if existing == next {
        return existing;
    }
    if existing == CanonicalType::Unknown {
        return next;
    }
    if next == CanonicalType::Unknown {
        return existing;
    }
    match (existing, next) {
        (CanonicalType::Int64, CanonicalType::Uint64)
        | (CanonicalType::Uint64, CanonicalType::Int64) => CanonicalType::Int64,
        (CanonicalType::Int64 | CanonicalType::Uint64, CanonicalType::Float64)
        | (CanonicalType::Float64, CanonicalType::Int64 | CanonicalType::Uint64) => {
            CanonicalType::Float64
        }
        _ => CanonicalType::Text,
    }
}
