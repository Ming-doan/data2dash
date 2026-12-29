//! Exact JSON encoding, column checks, and a single row/byte budget for query results.

use std::io::Write;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::sources::{CanonicalType, ConnectorErrorCode};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{CellValue, ConnectorError, DEFAULT_QUERY_MAX_BYTES, DEFAULT_QUERY_MAX_ROWS};

pub const MAX_QUERY_COLUMNS: usize = 1_000;
pub const MAX_COLUMNS_HEADER_BYTES: usize = 256 * 1024;
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverLimit {
    Cut,
    Fail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultLimits {
    pub max_rows: u64,
    pub max_bytes: u64,
    pub over: OverLimit,
}

impl Default for ResultLimits {
    fn default() -> Self {
        Self {
            max_rows: DEFAULT_QUERY_MAX_ROWS,
            max_bytes: DEFAULT_QUERY_MAX_BYTES,
            over: OverLimit::Cut,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutReason {
    Rows,
    Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    More,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryColumn {
    pub name: String,
    pub data_type: String,
    pub canonical_type: CanonicalType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<u32>,
}

pub trait ResultSink: Send {
    fn columns<'a>(
        &'a mut self,
        columns: Vec<QueryColumn>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>>;

    fn row<'a>(&'a mut self, cells: Vec<CellValue>) -> BoxFuture<'a, Result<Flow, ConnectorError>>;
}

/// Validates column count and serialized header size before the first row is admitted.
pub fn check_columns(columns: &[QueryColumn]) -> Result<(), ConnectorError> {
    if columns.len() > MAX_QUERY_COLUMNS {
        return Err(ConnectorError::new(
            ConnectorErrorCode::TooManyColumns,
            format!("query returned more than {MAX_QUERY_COLUMNS} columns"),
        ));
    }
    let header_bytes = serde_json::to_vec(&serde_json::json!({ "columns": columns }))
        .map_err(|_| ConnectorError::new(ConnectorErrorCode::Internal, "cannot encode columns"))?
        .len();
    if header_bytes > MAX_COLUMNS_HEADER_BYTES {
        return Err(ConnectorError::new(
            ConnectorErrorCode::TooManyColumns,
            "query column metadata exceeds the 256 KiB limit",
        ));
    }
    Ok(())
}

/// Tracks row count and exact JSON-line byte count against [`ResultLimits`].
#[derive(Clone, Debug)]
pub struct RowBudget {
    limits: ResultLimits,
    rows: u64,
    bytes: u64,
    cut: Option<CutReason>,
}

impl RowBudget {
    #[must_use]
    pub fn new(limits: ResultLimits) -> Self {
        Self {
            limits,
            rows: 0,
            bytes: 0,
            cut: None,
        }
    }

    #[must_use]
    pub fn limits(&self) -> ResultLimits {
        self.limits
    }

    #[must_use]
    pub fn rows(&self) -> u64 {
        self.rows
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    #[must_use]
    pub fn cut(&self) -> Option<CutReason> {
        self.cut
    }

    /// Checks whether a row of `line_bytes` fits in the budget. Sees row `max_rows + 1` before
    /// cutting, so an exact `max_rows` result finishes without `cut`.
    pub fn admit(&mut self, line_bytes: u64) -> Result<Flow, ConnectorError> {
        if self.rows == 0 && self.limits.max_rows > 0 && line_bytes > self.limits.max_bytes {
            return Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "first row exceeds the result byte limit",
            ));
        }

        if self.rows >= self.limits.max_rows {
            return match self.limits.over {
                OverLimit::Cut => {
                    self.cut = Some(CutReason::Rows);
                    Ok(Flow::Stop)
                }
                OverLimit::Fail => Err(ConnectorError::new(
                    ConnectorErrorCode::ResultTooLarge,
                    "query result exceeds the row limit",
                )),
            };
        }

        if self.bytes.saturating_add(line_bytes) > self.limits.max_bytes {
            return match self.limits.over {
                OverLimit::Cut => {
                    self.cut = Some(CutReason::Bytes);
                    Ok(Flow::Stop)
                }
                OverLimit::Fail => Err(ConnectorError::new(
                    ConnectorErrorCode::ResultTooLarge,
                    "query result exceeds the byte limit",
                )),
            };
        }

        self.rows += 1;
        self.bytes += line_bytes;
        Ok(Flow::More)
    }
}

/// Writes one row as a compact JSON array ending with `\n` into `out`, stopping immediately if
/// the encoded line would exceed `max` bytes.
pub fn write_row(cells: &[CellValue], out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    out.clear();
    push_bytes(out, b"[", max)?;
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            push_bytes(out, b",", max)?;
        }
        write_cell(cell, out, max)?;
    }
    push_bytes(out, b"]\n", max)?;
    Ok(())
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8], max: usize) -> Result<(), ConnectorError> {
    if out.len().saturating_add(bytes.len()) > max {
        return Err(ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "row exceeds the maximum byte limit",
        ));
    }
    out.extend_from_slice(bytes);
    Ok(())
}

fn write_json_str(s: &str, out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    // Escaping can expand control bytes; still pre-check the raw byte length first.
    if out.len().saturating_add(s.len()).saturating_add(2) > max {
        return Err(ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "row exceeds the maximum byte limit",
        ));
    }
    serde_json::to_writer(&mut *out, s)
        .map_err(|_| ConnectorError::new(ConnectorErrorCode::Internal, "cannot encode cell"))?;
    if out.len() > max {
        return Err(ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "row exceeds the maximum byte limit",
        ));
    }
    Ok(())
}

fn write_cell(cell: &CellValue, out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    match cell {
        CellValue::Null => push_bytes(out, b"null", max),
        CellValue::Boolean(true) => push_bytes(out, b"true", max),
        CellValue::Boolean(false) => push_bytes(out, b"false", max),
        CellValue::Int64(v) => {
            let mut buf = [0u8; 32];
            let mut cursor = &mut buf[..];
            let _ = write!(cursor, "\"{v}\"");
            let written = 32 - cursor.len();
            push_bytes(out, &buf[..written], max)
        }
        CellValue::Uint64(v) => {
            let mut buf = [0u8; 32];
            let mut cursor = &mut buf[..];
            let _ = write!(cursor, "\"{v}\"");
            let written = 32 - cursor.len();
            push_bytes(out, &buf[..written], max)
        }
        CellValue::Float64(v) => {
            if v.is_nan() {
                push_bytes(out, b"\"NaN\"", max)
            } else if *v == f64::INFINITY {
                push_bytes(out, b"\"Infinity\"", max)
            } else if *v == f64::NEG_INFINITY {
                push_bytes(out, b"\"-Infinity\"", max)
            } else {
                let normalized = if *v == 0.0 { 0.0 } else { *v };
                let num = serde_json::Number::from_f64(normalized).ok_or_else(|| {
                    ConnectorError::new(ConnectorErrorCode::Internal, "invalid float value")
                })?;
                let text = num.to_string();
                push_bytes(out, text.as_bytes(), max)
            }
        }
        CellValue::Decimal(s)
        | CellValue::Text(s)
        | CellValue::Date(s)
        | CellValue::Time(s)
        | CellValue::Timestamp(s)
        | CellValue::TimestampTz(s)
        | CellValue::JsonRaw(s) => write_json_str(s, out, max),
        CellValue::Uuid(u) => {
            let s = u.to_string();
            write_json_str(&s, out, max)
        }
        CellValue::Json(v) => write_json_value(v, out, max),
        CellValue::Bytes(bytes) => {
            let encoded_len = bytes.len().div_ceil(3) * 4;
            if out.len().saturating_add(encoded_len).saturating_add(2) > max {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::RowTooLarge,
                    "row exceeds the maximum byte limit",
                ));
            }
            let encoded = BASE64_STANDARD.encode(bytes);
            write_json_str(&encoded, out, max)
        }
    }
}

fn write_json_value(v: &Value, out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    let encoded = serde_json::to_vec(v)
        .map_err(|_| ConnectorError::new(ConnectorErrorCode::Internal, "cannot encode json"))?;
    push_bytes(out, &encoded, max)
}

/// In-memory [`ResultSink`] backed by [`RowBudget`], used by tests and conformance checks.
#[derive(Debug)]
pub struct CollectSink {
    pub columns: Vec<QueryColumn>,
    pub columns_calls: usize,
    pub rows: Vec<Vec<CellValue>>,
    pub budget: RowBudget,
    scratch: Vec<u8>,
}

impl CollectSink {
    #[must_use]
    pub fn new(limits: ResultLimits) -> Self {
        Self {
            columns: Vec::new(),
            columns_calls: 0,
            rows: Vec::new(),
            budget: RowBudget::new(limits),
            scratch: Vec::new(),
        }
    }

    #[must_use]
    pub fn row_count(&self) -> u64 {
        self.budget.rows()
    }

    #[must_use]
    pub fn bytes_sent(&self) -> u64 {
        self.budget.bytes()
    }

    #[must_use]
    pub fn cut(&self) -> Option<CutReason> {
        self.budget.cut()
    }
}

impl ResultSink for CollectSink {
    fn columns<'a>(
        &'a mut self,
        columns: Vec<QueryColumn>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.columns_calls += 1;
            if self.columns_calls > 1 {
                return Err(ConnectorError::new(
                    ConnectorErrorCode::Internal,
                    "columns reported more than once",
                ));
            }
            check_columns(&columns)?;
            self.columns = columns;
            Ok(())
        })
    }

    fn row<'a>(&'a mut self, cells: Vec<CellValue>) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move {
            let max = usize::try_from(self.budget.limits().max_bytes).unwrap_or(usize::MAX);
            // Only the first row failing the max-bytes check maps to RowTooLarge; later rows
            // exceeding the total limit are governed by RowBudget::admit (Cut or ResultTooLarge).
            let write_cap = if self.budget.rows() == 0 && self.budget.limits().max_rows > 0 {
                max
            } else {
                MAX_LINE_BYTES
            };
            write_row(&cells, &mut self.scratch, write_cap)?;
            let line_bytes = self.scratch.len() as u64;
            let flow = self.budget.admit(line_bytes)?;
            if flow == Flow::More {
                self.rows.push(cells);
            }
            Ok(flow)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_budget_counts_exact_limit_and_cuts_next_row() {
        let mut budget = RowBudget::new(ResultLimits {
            max_rows: 2,
            max_bytes: 100,
            over: OverLimit::Cut,
        });
        assert_eq!(budget.admit(10).unwrap(), Flow::More);
        assert_eq!(budget.admit(10).unwrap(), Flow::More);
        assert_eq!(budget.rows(), 2);
        assert_eq!(budget.cut(), None);

        assert_eq!(budget.admit(10).unwrap(), Flow::Stop);
        assert_eq!(budget.rows(), 2);
        assert_eq!(budget.cut(), Some(CutReason::Rows));
    }

    #[test]
    fn row_budget_first_row_over_bytes_is_row_too_large() {
        let mut budget = RowBudget::new(ResultLimits {
            max_rows: 10,
            max_bytes: 10,
            over: OverLimit::Cut,
        });
        let err = budget.admit(11).unwrap_err();
        assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
    }

    #[test]
    fn row_budget_fail_mode_returns_result_too_large() {
        let mut budget = RowBudget::new(ResultLimits {
            max_rows: 1,
            max_bytes: 100,
            over: OverLimit::Fail,
        });
        assert_eq!(budget.admit(10).unwrap(), Flow::More);
        let err = budget.admit(10).unwrap_err();
        assert_eq!(err.code, ConnectorErrorCode::ResultTooLarge);
    }

    #[test]
    fn check_columns_enforces_count_and_header_size() {
        let cols: Vec<QueryColumn> = (0..1000)
            .map(|i| QueryColumn {
                name: format!("c{i}"),
                data_type: "int".to_owned(),
                canonical_type: CanonicalType::Int64,
                precision: None,
                scale: None,
            })
            .collect();
        check_columns(&cols).unwrap();

        let mut too_many = cols.clone();
        too_many.push(QueryColumn {
            name: "extra".to_owned(),
            data_type: "int".to_owned(),
            canonical_type: CanonicalType::Int64,
            precision: None,
            scale: None,
        });
        assert_eq!(
            check_columns(&too_many).unwrap_err().code,
            ConnectorErrorCode::TooManyColumns
        );

        let huge_col = vec![QueryColumn {
            name: "a".repeat(256 * 1024),
            data_type: "text".to_owned(),
            canonical_type: CanonicalType::Text,
            precision: None,
            scale: None,
        }];
        assert_eq!(
            check_columns(&huge_col).unwrap_err().code,
            ConnectorErrorCode::TooManyColumns
        );
    }
}
