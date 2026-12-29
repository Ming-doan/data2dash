//! Exact JSON encoding, column checks, zero-tree row validation, and a single row/byte budget
//! shared by every connector and preview path.

use std::io::Write;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::sources::{CanonicalType, ConnectorErrorCode, ErrorPosition};
use data2dash_sqlguard::{ErrorCode as GuardErrorCode, GuardError};
use futures_util::future::BoxFuture;
use serde::de::{self, DeserializeSeed, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{CellValue, ConnectorError, DEFAULT_QUERY_MAX_BYTES, DEFAULT_QUERY_MAX_ROWS};

pub const MAX_QUERY_COLUMNS: usize = 1_000;
pub const MAX_COLUMNS_HEADER_BYTES: usize = 256 * 1024;
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_JSON_ROW_DEPTH: u8 = 32;

/// Marker returned by [`JsonRowWriter`] when writing the next byte would exceed the active row
/// byte budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowBudgetExceeded;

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

/// Destination for a connector's streaming query output.
///
/// Connectors decode each row straight into one compact JSON array line (`[c0,c1,...]\n`) capped
/// by [`Self::row_byte_cap`] and never materialize a cell tree in memory.
pub trait ResultSink: Send {
    fn columns<'a>(
        &'a mut self,
        columns: Vec<QueryColumn>,
    ) -> BoxFuture<'a, Result<(), ConnectorError>>;

    /// Maximum bytes allowed for the next encoded JSON row line (including the trailing `\n`),
    /// or `0` when the row limit has already been reached.
    fn row_byte_cap(&self) -> usize {
        MAX_LINE_BYTES
    }

    /// Admits one pre-encoded compact JSON array line ending with `\n`.
    fn row_json<'a>(
        &'a mut self,
        json_line: &'a [u8],
    ) -> BoxFuture<'a, Result<Flow, ConnectorError>>;

    /// Called when encoding or reading the next row stopped because it exceeded
    /// [`Self::row_byte_cap`].
    fn row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>>;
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
///
/// This is the single budget type used by all connectors and previews.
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

    /// Maximum bytes allowed for the next encoded JSON row line (including `\n`), capped at
    /// [`MAX_LINE_BYTES`], or `0` if the row limit is already reached.
    #[must_use]
    pub fn row_byte_cap(&self) -> usize {
        if self.rows >= self.limits.max_rows {
            return 0;
        }
        let remaining = if self.rows == 0 {
            self.limits.max_bytes
        } else {
            self.limits.max_bytes.saturating_sub(self.bytes)
        };
        usize::try_from(remaining)
            .unwrap_or(MAX_LINE_BYTES)
            .min(MAX_LINE_BYTES)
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

        if line_bytes > MAX_LINE_BYTES as u64 {
            return Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "row exceeds the maximum byte limit",
            ));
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

    /// Applies the budget decision when writing or reading the next row stopped at
    /// [`Self::row_byte_cap`].
    pub fn on_row_exceeded_cap(&mut self) -> Result<Flow, ConnectorError> {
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
        if self.rows == 0 {
            return Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "first row exceeds the result byte limit",
            ));
        }
        let remaining = self.limits.max_bytes.saturating_sub(self.bytes);
        if remaining <= MAX_LINE_BYTES as u64 {
            match self.limits.over {
                OverLimit::Cut => {
                    self.cut = Some(CutReason::Bytes);
                    Ok(Flow::Stop)
                }
                OverLimit::Fail => Err(ConnectorError::new(
                    ConnectorErrorCode::ResultTooLarge,
                    "query result exceeds the byte limit",
                )),
            }
        } else {
            Err(ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "row exceeds the maximum byte limit",
            ))
        }
    }
}

/// Streams one compact JSON array row (`[c0,c1,...]\n`) directly into a reusable byte buffer,
/// counting every written byte (brackets, commas, quotes, escapes) and stopping immediately at
/// `max_bytes`.
pub struct JsonRowWriter<'a> {
    out: &'a mut Vec<u8>,
    max_bytes: usize,
    cells_written: usize,
}

impl<'a> JsonRowWriter<'a> {
    /// Clears `out` and starts a new JSON array line capped at `max_bytes` total bytes
    /// (including `[`, `]`, and trailing `\n`).
    pub fn begin(out: &'a mut Vec<u8>, max_bytes: usize) -> Result<Self, RowBudgetExceeded> {
        out.clear();
        let mut writer = Self {
            out,
            max_bytes,
            cells_written: 0,
        };
        writer.push_byte(b'[')?;
        Ok(writer)
    }

    /// Writes `,` before any cell after the first.
    pub fn begin_cell(&mut self) -> Result<(), RowBudgetExceeded> {
        if self.cells_written > 0 {
            self.push_byte(b',')?;
        }
        self.cells_written += 1;
        Ok(())
    }

    #[inline]
    pub fn push_byte(&mut self, byte: u8) -> Result<(), RowBudgetExceeded> {
        if self.out.len() >= self.max_bytes {
            return Err(RowBudgetExceeded);
        }
        self.out.push(byte);
        Ok(())
    }

    #[inline]
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<(), RowBudgetExceeded> {
        if self.out.len().saturating_add(bytes.len()) > self.max_bytes {
            return Err(RowBudgetExceeded);
        }
        self.out.extend_from_slice(bytes);
        Ok(())
    }

    pub fn write_null(&mut self) -> Result<(), RowBudgetExceeded> {
        self.push_bytes(b"null")
    }

    pub fn write_bool(&mut self, v: bool) -> Result<(), RowBudgetExceeded> {
        self.push_bytes(if v { b"true" } else { b"false" })
    }

    pub fn write_i64(&mut self, v: i64) -> Result<(), RowBudgetExceeded> {
        let mut buf = [0u8; 32];
        let mut cursor = &mut buf[..];
        let _ = write!(cursor, "\"{v}\"");
        let written = 32 - cursor.len();
        self.push_bytes(&buf[..written])
    }

    pub fn write_u64(&mut self, v: u64) -> Result<(), RowBudgetExceeded> {
        let mut buf = [0u8; 32];
        let mut cursor = &mut buf[..];
        let _ = write!(cursor, "\"{v}\"");
        let written = 32 - cursor.len();
        self.push_bytes(&buf[..written])
    }

    pub fn write_f64(&mut self, v: f64) -> Result<(), RowBudgetExceeded> {
        if v.is_nan() {
            self.push_bytes(b"\"NaN\"")
        } else if v == f64::INFINITY {
            self.push_bytes(b"\"Infinity\"")
        } else if v == f64::NEG_INFINITY {
            self.push_bytes(b"\"-Infinity\"")
        } else {
            let normalized = if v == 0.0 { 0.0 } else { v };
            let Some(num) = serde_json::Number::from_f64(normalized) else {
                return self.push_bytes(b"null");
            };
            let text = num.to_string();
            self.push_bytes(text.as_bytes())
        }
    }

    pub fn write_uuid(&mut self, u: uuid::Uuid) -> Result<(), RowBudgetExceeded> {
        let mut buf = [0u8; 38];
        buf[0] = b'"';
        let len = u.hyphenated().encode_lower(&mut buf[1..37]).len();
        buf[1 + len] = b'"';
        self.push_bytes(&buf[..len + 2])
    }

    /// Writes `s` as an escaped JSON string straight into `self.out`, stopping immediately if
    /// writing any escaped character would exceed `max_bytes`.
    pub fn write_str(&mut self, s: &str) -> Result<(), RowBudgetExceeded> {
        if self.out.len().saturating_add(s.len()).saturating_add(2) > self.max_bytes {
            return Err(RowBudgetExceeded);
        }
        self.push_byte(b'"')?;
        let bytes = s.as_bytes();
        let mut start = 0usize;
        for (idx, &b) in bytes.iter().enumerate() {
            let escaped: &[u8] = match b {
                b'"' => b"\\\"",
                b'\\' => b"\\\\",
                0x08 => b"\\b",
                0x0c => b"\\f",
                b'\n' => b"\\n",
                b'\r' => b"\\r",
                b'\t' => b"\\t",
                c if c < 0x20 => {
                    if start < idx {
                        self.push_bytes(&bytes[start..idx])?;
                    }
                    let hex = [
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        hex_nibble(c >> 4),
                        hex_nibble(c & 0x0f),
                    ];
                    self.push_bytes(&hex)?;
                    start = idx + 1;
                    continue;
                }
                _ => continue,
            };
            if start < idx {
                self.push_bytes(&bytes[start..idx])?;
            }
            self.push_bytes(escaped)?;
            start = idx + 1;
        }
        if start < bytes.len() {
            self.push_bytes(&bytes[start..])?;
        }
        self.push_byte(b'"')
    }

    /// Streams base64-encoded bytes straight into `self.out` using a small stack buffer, stopping
    /// immediately if the encoded string would exceed `max_bytes`.
    pub fn write_base64(&mut self, bytes: &[u8]) -> Result<(), RowBudgetExceeded> {
        let encoded_len = bytes.len().div_ceil(3).saturating_mul(4);
        if self.out.len().saturating_add(encoded_len).saturating_add(2) > self.max_bytes {
            return Err(RowBudgetExceeded);
        }
        self.push_byte(b'"')?;
        let mut chunk_out = [0u8; 4096];
        for chunk in bytes.chunks(3072) {
            let written = BASE64_STANDARD
                .encode_slice(chunk, &mut chunk_out)
                .map_err(|_| RowBudgetExceeded)?;
            self.push_bytes(&chunk_out[..written])?;
        }
        self.push_byte(b'"')
    }

    pub fn write_cell(&mut self, cell: &CellValue) -> Result<(), RowBudgetExceeded> {
        match cell {
            CellValue::Null => self.write_null(),
            CellValue::Boolean(v) => self.write_bool(*v),
            CellValue::Int64(v) => self.write_i64(*v),
            CellValue::Uint64(v) => self.write_u64(*v),
            CellValue::Float64(v) => self.write_f64(*v),
            CellValue::Decimal(s)
            | CellValue::Text(s)
            | CellValue::Date(s)
            | CellValue::Time(s)
            | CellValue::Timestamp(s)
            | CellValue::TimestampTz(s)
            | CellValue::JsonRaw(s) => self.write_str(s),
            CellValue::Uuid(u) => self.write_uuid(*u),
            CellValue::Json(v) => self.write_json_value(v),
            CellValue::Bytes(bytes) => self.write_base64(bytes),
            CellValue::Array(items) => {
                self.push_byte(b'[')?;
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        self.push_byte(b',')?;
                    }
                    self.write_cell(item)?;
                }
                self.push_byte(b']')
            }
        }
    }

    fn write_json_value(&mut self, v: &Value) -> Result<(), RowBudgetExceeded> {
        let mut writer = BoundedSliceWrite {
            out: self.out,
            max_bytes: self.max_bytes,
            overflowed: false,
        };
        serde_json::to_writer(&mut writer, v).map_err(|_| RowBudgetExceeded)
    }

    /// Terminates the JSON array with `]\n` and returns the completed line slice.
    pub fn finish(mut self) -> Result<&'a [u8], RowBudgetExceeded> {
        self.push_bytes(b"]\n")?;
        Ok(&self.out[..])
    }
}

const fn hex_nibble(n: u8) -> u8 {
    match n {
        0..=9 => b'0' + n,
        _ => b'a' + (n - 10),
    }
}

struct BoundedSliceWrite<'a> {
    out: &'a mut Vec<u8>,
    max_bytes: usize,
    overflowed: bool,
}

impl Write for BoundedSliceWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.out.len().saturating_add(buf.len()) > self.max_bytes {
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

/// Writes one row of [`CellValue`]s as a compact JSON array ending with `\n` into `out`,
/// stopping immediately if the encoded line would exceed `max` bytes.
pub fn write_row(cells: &[CellValue], out: &mut Vec<u8>, max: usize) -> Result<(), ConnectorError> {
    let mut writer = JsonRowWriter::begin(out, max).map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "row exceeds the maximum byte limit",
        )
    })?;
    for cell in cells {
        writer.begin_cell().map_err(|_| {
            ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "row exceeds the maximum byte limit",
            )
        })?;
        writer.write_cell(cell).map_err(|_| {
            ConnectorError::new(
                ConnectorErrorCode::RowTooLarge,
                "row exceeds the maximum byte limit",
            )
        })?;
    }
    writer.finish().map_err(|_| {
        ConnectorError::new(
            ConnectorErrorCode::RowTooLarge,
            "row exceeds the maximum byte limit",
        )
    })?;
    Ok(())
}

/// Validates that `line` is one compact JSON array of exactly `expected_cols` cells with nested
/// array depth capped at [`MAX_JSON_ROW_DEPTH`] and no unexpected JSON objects, without building
/// any value tree in memory.
pub fn validate_json_row_line(line: &[u8], expected_cols: usize) -> Result<(), String> {
    let trimmed = line.strip_suffix(b"\n").unwrap_or(line);
    // Validate raw JSON syntax without allocating a Value tree.
    let raw: &serde_json::value::RawValue =
        serde_json::from_slice(trimmed).map_err(|err| err.to_string())?;
    let mut de = serde_json::Deserializer::from_str(raw.get());
    RowShapeSeed { expected_cols }
        .deserialize(&mut de)
        .map_err(|err| err.to_string())?;
    de.end().map_err(|err| err.to_string())?;
    Ok(())
}

struct RowShapeSeed {
    expected_cols: usize,
}

impl<'de> DeserializeSeed<'de> for RowShapeSeed {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(RowShapeVisitor {
            expected_cols: self.expected_cols,
        })
    }
}

struct RowShapeVisitor {
    expected_cols: usize,
}

impl<'de> Visitor<'de> for RowShapeVisitor {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array of row cells")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        for _ in 0..self.expected_cols {
            if seq.next_element_seed(CellShapeSeed { depth: 0 })?.is_none() {
                return Err(de::Error::custom("row has fewer cells than columns"));
            }
        }
        if seq.next_element_seed(RejectExtraCell)?.is_some() {
            return Err(de::Error::custom("row has more cells than columns"));
        }
        Ok(())
    }
}

struct RejectExtraCell;

impl<'de> DeserializeSeed<'de> for RejectExtraCell {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, _deserializer: D) -> Result<(), D::Error> {
        Err(de::Error::custom("row has more cells than columns"))
    }
}

struct CellShapeSeed {
    depth: u8,
}

impl<'de> DeserializeSeed<'de> for CellShapeSeed {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for CellShapeSeed {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a scalar or nested array cell")
    }

    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _v: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _v: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _v: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _v: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_borrowed_str<E: de::Error>(self, _v: &'de str) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _v: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if self.depth >= MAX_JSON_ROW_DEPTH {
            return Err(de::Error::custom("nested array exceeds depth limit"));
        }
        while seq
            .next_element_seed(CellShapeSeed {
                depth: self.depth + 1,
            })?
            .is_some()
        {}
        Ok(())
    }
}

/// Converts a single DuckDB preview cell string into its typed [`CellValue`].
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
        CanonicalType::Array => parse_preview_array_cell(text.as_bytes()).ok(),
        _ => None,
    }
    .unwrap_or(CellValue::Text(text))
}

fn parse_preview_array_cell(bytes: &[u8]) -> Result<CellValue, String> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let cell = PreviewArraySeed { depth: 0 }
        .deserialize(&mut de)
        .map_err(|err| err.to_string())?;
    de.end().map_err(|err| err.to_string())?;
    Ok(cell)
}

struct PreviewArraySeed {
    depth: u8,
}

impl<'de> DeserializeSeed<'de> for PreviewArraySeed {
    type Value = CellValue;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for PreviewArraySeed {
    type Value = CellValue;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a preview JSON array cell")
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
        Ok(CellValue::Uint64(v))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(CellValue::Float64(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(CellValue::Text(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(CellValue::Text(v))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        if self.depth >= MAX_JSON_ROW_DEPTH {
            return Err(de::Error::custom("nested array exceeds depth limit"));
        }
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(PreviewArraySeed {
            depth: self.depth + 1,
        })? {
            items.push(item);
        }
        Ok(CellValue::Array(items))
    }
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

/// In-memory [`ResultSink`] backed by [`RowBudget`], storing only raw compact JSON lines without
/// materializing cell trees.
#[derive(Debug)]
pub struct CollectSink {
    pub columns: Vec<QueryColumn>,
    pub columns_calls: usize,
    pub rows: Vec<Vec<u8>>,
    pub budget: RowBudget,
}

impl CollectSink {
    #[must_use]
    pub fn new(limits: ResultLimits) -> Self {
        Self {
            columns: Vec::new(),
            columns_calls: 0,
            rows: Vec::new(),
            budget: RowBudget::new(limits),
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

    /// Parses row `index` from its stored JSON line into JSON values for test assertions.
    #[must_use]
    pub fn row_json_values(&self, index: usize) -> Vec<Value> {
        serde_json::from_slice(&self.rows[index]).expect("collected row must be a JSON array")
    }

    /// Parses all stored JSON lines into JSON value rows for test assertions.
    #[must_use]
    pub fn all_json_rows(&self) -> Vec<Vec<Value>> {
        (0..self.rows.len())
            .map(|i| self.row_json_values(i))
            .collect()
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

    fn row_byte_cap(&self) -> usize {
        self.budget.row_byte_cap()
    }

    fn row_json<'a>(
        &'a mut self,
        json_line: &'a [u8],
    ) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move {
            let flow = self.budget.admit(json_line.len() as u64)?;
            if flow == Flow::More {
                self.rows.push(json_line.to_vec());
            }
            Ok(flow)
        })
    }

    fn row_exceeded_cap<'a>(&'a mut self) -> BoxFuture<'a, Result<Flow, ConnectorError>> {
        Box::pin(async move { self.budget.on_row_exceeded_cap() })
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
        assert_eq!(budget.row_byte_cap(), 100);
        assert_eq!(budget.admit(10).unwrap(), Flow::More);
        assert_eq!(budget.row_byte_cap(), 90);
        assert_eq!(budget.admit(10).unwrap(), Flow::More);
        assert_eq!(budget.row_byte_cap(), 0);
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

        let err2 = budget.on_row_exceeded_cap().unwrap_err();
        assert_eq!(err2.code, ConnectorErrorCode::RowTooLarge);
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
        validate_json_row_line(&line, cells.len()).unwrap();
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

    #[test]
    fn validate_json_row_line_checks_shape_depth_and_objects() {
        validate_json_row_line(b"[1,\"a\",null,[true,0.5]]\n", 4).unwrap();
        assert!(validate_json_row_line(b"[1,2]\n", 1).is_err());
        assert!(validate_json_row_line(b"[1]\n", 2).is_err());
        assert!(validate_json_row_line(b"[{\"x\":1}]\n", 1).is_err());
        assert!(validate_json_row_line(b"[1] trailing\n", 1).is_err());

        let mut deep = String::new();
        for _ in 0..35 {
            deep.push('[');
        }
        deep.push('1');
        for _ in 0..35 {
            deep.push(']');
        }
        deep.push('\n');
        assert!(validate_json_row_line(deep.as_bytes(), 1).is_err());
    }
}
