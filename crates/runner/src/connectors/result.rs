//! Exact JSON encoding, column checks, and a single row/byte budget for query results.

use std::io::Write;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::sources::{CanonicalType, ConnectorErrorCode, ErrorPosition};
use data2dash_sqlguard::{ErrorCode as GuardErrorCode, GuardError};
use futures_util::future::BoxFuture;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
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
    pub scale: Option<i32>,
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

struct BoundedWrite<'a> {
    out: &'a mut Vec<u8>,
    max: usize,
    overflowed: bool,
}

impl Write for BoundedWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.out.len().saturating_add(buf.len()) > self.max {
            self.overflowed = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "row exceeds the maximum byte limit",
            ));
        }
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn write_json_str(s: &str, out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    // Pre-check raw byte length and enforce the exact encoded byte ceiling inside the writer so
    // escaped characters (e.g. `\u0001`) stop at `max` before allocating an expanded buffer.
    if out.len().saturating_add(s.len()).saturating_add(2) > max {
        return Err(ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "row exceeds the maximum byte limit",
        ));
    }
    let mut writer = BoundedWrite {
        out,
        max,
        overflowed: false,
    };
    if let Err(_err) = serde_json::to_writer(&mut writer, s) {
        if writer.overflowed {
            return Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "row exceeds the maximum byte limit",
            ));
        }
        return Err(ConnectorError::new(
            ConnectorErrorCode::Internal,
            "cannot encode cell",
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
        CellValue::Array(items) => {
            push_bytes(out, b"[", max)?;
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    push_bytes(out, b",", max)?;
                }
                write_cell(item, out, max)?;
            }
            push_bytes(out, b"]", max)
        }
    }
}

fn write_json_value(v: &Value, out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    let encoded = serde_json::to_vec(v)
        .map_err(|_| ConnectorError::new(ConnectorErrorCode::Internal, "cannot encode json"))?;
    push_bytes(out, &encoded, max)
}

/// Converts a single DuckDB formatted cell string into its typed [`CellValue`].
#[must_use]
pub fn cell_from_duckdb_str(canonical_type: CanonicalType, text: String) -> CellValue {
    match canonical_type {
        CanonicalType::Boolean => text.parse().map(CellValue::Boolean).ok(),
        CanonicalType::Int64 => text.parse().map(CellValue::Int64).ok(),
        CanonicalType::Uint64 => text.parse().map(CellValue::Uint64).ok(),
        CanonicalType::Float64 => text.parse().map(CellValue::Float64).ok(),
        CanonicalType::Decimal => return CellValue::Decimal(text),
        CanonicalType::Uuid => uuid::Uuid::parse_str(&text).map(CellValue::Uuid).ok(),
        CanonicalType::Date => return CellValue::Date(text),
        CanonicalType::Time => return CellValue::Time(text),
        CanonicalType::Timestamp => return CellValue::Timestamp(text),
        CanonicalType::TimestampTz => return CellValue::TimestampTz(text),
        CanonicalType::Json => return CellValue::JsonRaw(text),
        CanonicalType::Binary => BASE64_STANDARD.decode(&text).map(CellValue::Bytes).ok(),
        CanonicalType::Array => parse_json_array_cell(text.as_bytes()).ok(),
        _ => None,
    }
    .unwrap_or(CellValue::Text(text))
}

fn parse_json_array_cell(bytes: &[u8]) -> Result<CellValue, String> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let cell = CellSeed {
        canonical_type: CanonicalType::Array,
        text_typed: false,
        depth: 0,
    }
    .deserialize(&mut de)
    .map_err(|err| err.to_string())?;
    de.end().map_err(|err| err.to_string())?;
    Ok(cell)
}

fn cell_from_duckdb_borrowed(canonical_type: CanonicalType, text: &str) -> CellValue {
    match canonical_type {
        CanonicalType::Boolean => {
            if let Ok(v) = text.parse::<bool>() {
                return CellValue::Boolean(v);
            }
        }
        CanonicalType::Int64 => {
            if let Ok(v) = text.parse::<i64>() {
                return CellValue::Int64(v);
            }
        }
        CanonicalType::Uint64 => {
            if let Ok(v) = text.parse::<u64>() {
                return CellValue::Uint64(v);
            }
        }
        CanonicalType::Float64 => {
            if let Ok(v) = text.parse::<f64>() {
                return CellValue::Float64(v);
            }
        }
        _ => {}
    }
    cell_from_duckdb_str(canonical_type, text.to_owned())
}

/// Parses one NDJSON row line `[c0, c1, ...]` directly into `Vec<CellValue>`, stopping
/// mid-parse without allocating further elements if a row has more cells than `columns`.
pub fn parse_stream_row_line(
    line: &[u8],
    columns: &[QueryColumn],
    text_typed: bool,
) -> Result<Vec<CellValue>, String> {
    let mut de = serde_json::Deserializer::from_slice(line);
    let cells = RowSeed {
        columns,
        text_typed,
    }
    .deserialize(&mut de)
    .map_err(|err| err.to_string())?;
    de.end().map_err(|err| err.to_string())?;
    Ok(cells)
}

/// Maps a [`GuardError`] consistently across every SQL-capable connector.
#[must_use]
pub fn map_guard_error(err: GuardError) -> ConnectorError {
    let code = match err.code {
        GuardErrorCode::EmptyQuery | GuardErrorCode::TokenizeError | GuardErrorCode::ParseError => {
            ConnectorErrorCode::SyntaxError
        }
        _ => ConnectorErrorCode::ReadOnlyViolation,
    };
    let line = u32::try_from(err.line).unwrap_or(u32::MAX);
    let column = u32::try_from(err.column).unwrap_or(u32::MAX);
    ConnectorError::new(code, err.detail)
        .with_position(ErrorPosition { line, column })
        .with_hint(err.message_key)
}

struct RowSeed<'a> {
    columns: &'a [QueryColumn],
    text_typed: bool,
}

impl<'de> DeserializeSeed<'de> for RowSeed<'_> {
    type Value = Vec<CellValue>;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(RowVisitor {
            columns: self.columns,
            text_typed: self.text_typed,
        })
    }
}

struct RowVisitor<'a> {
    columns: &'a [QueryColumn],
    text_typed: bool,
}

impl<'de> Visitor<'de> for RowVisitor<'_> {
    type Value = Vec<CellValue>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array of row cells")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut cells = Vec::with_capacity(self.columns.len());
        for col in self.columns {
            let Some(cell) = seq.next_element_seed(CellSeed {
                canonical_type: col.canonical_type,
                text_typed: self.text_typed,
                depth: 0,
            })?
            else {
                return Err(de::Error::custom("row has fewer cells than columns"));
            };
            cells.push(cell);
        }
        // Fail immediately at the first extra element without parsing remaining array items.
        if seq.next_element_seed(RejectExtraCell)?.is_some() {
            return Err(de::Error::custom("row has more cells than columns"));
        }
        Ok(cells)
    }
}

struct RejectExtraCell;

impl<'de> DeserializeSeed<'de> for RejectExtraCell {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, _deserializer: D) -> Result<(), D::Error> {
        Err(de::Error::custom("row has more cells than columns"))
    }
}

struct CellSeed {
    canonical_type: CanonicalType,
    text_typed: bool,
    depth: u8,
}

impl<'de> DeserializeSeed<'de> for CellSeed {
    type Value = CellValue;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for CellSeed {
    type Value = CellValue;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a query cell value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(CellValue::Null)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(CellValue::Boolean(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(CellValue::Int64(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        if !self.text_typed
            && let Ok(signed) = i64::try_from(v)
        {
            return Ok(CellValue::Int64(signed));
        }
        Ok(CellValue::Uint64(v))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(CellValue::Float64(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        if self.text_typed {
            Ok(cell_from_duckdb_borrowed(self.canonical_type, v))
        } else {
            Ok(CellValue::Text(v.to_owned()))
        }
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        if self.text_typed {
            Ok(cell_from_duckdb_str(self.canonical_type, v))
        } else {
            Ok(CellValue::Text(v))
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        if self.depth == 0 && self.canonical_type != CanonicalType::Array {
            return Err(de::Error::custom(
                "unexpected JSON array for non-array column",
            ));
        }
        if self.depth >= 32 {
            return Err(de::Error::custom("nested array exceeds depth limit"));
        }
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(CellSeed {
            canonical_type: CanonicalType::Array,
            text_typed: false,
            depth: self.depth + 1,
        })? {
            items.push(item);
        }
        Ok(CellValue::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Some(key) = map.next_key::<&str>()? else {
            return Err(de::Error::custom("empty cell object"));
        };
        if key != "b" {
            return Err(de::Error::custom("unexpected cell object key"));
        }
        let encoded: &str = map.next_value()?;
        let bytes = BASE64_STANDARD
            .decode(encoded)
            .map_err(|_| de::Error::custom("invalid base64 cell bytes"))?;
        if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
            return Err(de::Error::custom("unexpected extra key in cell object"));
        }
        Ok(CellValue::Bytes(bytes))
    }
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

    #[test]
    fn write_row_and_wire_json_match_exact_type_table() {
        let uid = uuid::Uuid::parse_str("01900000-0000-7000-8000-000000000042").unwrap();
        let cells = vec![
            CellValue::Null,
            CellValue::Boolean(true),
            CellValue::Boolean(false),
            CellValue::Int64(9_223_372_036_854_775_807),
            CellValue::Uint64(18_446_744_073_709_551_615),
            CellValue::Decimal("1.50".to_owned()),
            CellValue::Float64(0.1),
            CellValue::Float64(f64::NAN),
            CellValue::Float64(f64::INFINITY),
            CellValue::Float64(f64::NEG_INFINITY),
            CellValue::Text("hello".to_owned()),
            CellValue::Uuid(uid),
            CellValue::Date("2026-01-31".to_owned()),
            CellValue::Time("13:05:00.5".to_owned()),
            CellValue::Timestamp("2026-01-31T13:05:00".to_owned()),
            CellValue::TimestampTz("2026-01-31T06:05:00Z".to_owned()),
            CellValue::JsonRaw("{\"a\":1,\"huge\":1e400}".to_owned()),
            CellValue::Bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
            CellValue::Array(vec![CellValue::Int64(1), CellValue::Int64(2)]),
            CellValue::Text("(7,hello)".to_owned()),
        ];

        let mut line = Vec::new();
        write_row(&cells, &mut line, usize::MAX).unwrap();
        assert!(line.ends_with(b"\n"));
        let text = std::str::from_utf8(&line[..line.len() - 1]).unwrap();
        assert_eq!(
            text,
            r#"[null,true,false,"9223372036854775807","18446744073709551615","1.50",0.1,"NaN","Infinity","-Infinity","hello","01900000-0000-7000-8000-000000000042","2026-01-31","13:05:00.5","2026-01-31T13:05:00","2026-01-31T06:05:00Z","{\"a\":1,\"huge\":1e400}","3q2+7w==",["1","2"],"(7,hello)"]"#
        );

        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        let wire: Vec<serde_json::Value> = cells.iter().map(CellValue::to_wire_json).collect();
        assert_eq!(parsed, serde_json::Value::Array(wire));

        // Array writing stops at max without building unbounded buffers.
        let large_array = vec![CellValue::Array(vec![CellValue::Int64(1); 100])];
        let err = write_row(&large_array, &mut line, 32).unwrap_err();
        assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
    }

    #[test]
    fn escaped_string_30_mb_stops_at_max_without_expanding() {
        let cells = [CellValue::Text("\x01".repeat(30 * 1024 * 1024))];
        let mut line = Vec::new();
        let err = write_row(&cells, &mut line, MAX_LINE_BYTES).unwrap_err();
        assert_eq!(err.code, ConnectorErrorCode::RowTooLarge);
        assert!(
            line.capacity() <= 64 * 1024 * 1024,
            "line buffer expanded to {} bytes instead of stopping at {MAX_LINE_BYTES}",
            line.capacity()
        );
    }
}
