//! Streaming, bounded NDJSON row collector with O(1) column schema inference and early cutoff.

use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use bytes::Bytes;
use data2dash_protocol::{
    scripts::{ScriptColumn, ScriptErrorCode},
    sources::CanonicalType,
};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value, value::RawValue};

use super::{
    error::ScriptError,
    ipc::{MAX_JSON_DEPTH, check_json_depth},
};

const STREAM_CHUNK_BYTES: usize = 256 * 1024;
/// Maximum columns allowed in a script result (keeps `RunScriptAnswer` safely below 256 KiB).
pub const MAX_SCRIPT_COLUMNS: usize = 1_000;
/// Maximum UTF-8 byte length of a single column name.
pub const MAX_COLUMN_NAME_BYTES: usize = 128;
/// Maximum JSON values/cells permitted inside a single returned row object.
pub const MAX_CELLS_PER_ROW: usize = 10_000;

struct ColumnState {
    name: String,
    canonical_type: CanonicalType,
    nullable: bool,
}

/// Validates returned JSON rows via a streaming `serde` deserializer (never building an unbounded
/// `Vec<Value>` tree), enforces row, byte, column, cell, and depth limits independently of Deno,
/// and produces NDJSON [`Bytes`] chunks.
pub struct RowCollector {
    max_rows: usize,
    max_bytes: usize,
    row_count: u64,
    result_bytes: u64,
    truncated: bool,
    columns: Vec<ColumnState>,
    col_index: HashMap<String, usize>,
    seen_in_row: Vec<bool>,
    buffer: Vec<u8>,
}

impl RowCollector {
    #[must_use]
    pub fn new(max_rows: usize, max_bytes: usize) -> Self {
        Self {
            max_rows,
            max_bytes,
            row_count: 0,
            result_bytes: 0,
            truncated: false,
            columns: Vec::new(),
            col_index: HashMap::new(),
            seen_in_row: Vec::new(),
            buffer: Vec::with_capacity(64 * 1024),
        }
    }

    #[must_use]
    pub fn is_truncated(&self) -> bool {
        self.truncated || self.row_count >= self.max_rows as u64
    }

    pub fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    /// Parses a raw JSON array of row objects incrementally on the calling (blocking) thread,
    /// stopping immediately at `max_rows`, `max_bytes`, `MAX_SCRIPT_COLUMNS`, `MAX_CELLS_PER_ROW`,
    /// or when `aborted` is set.
    pub fn ingest_raw_array(
        &mut self,
        raw: &RawValue,
        aborted: &AtomicBool,
    ) -> Result<Vec<Bytes>, ScriptError> {
        if aborted.load(Ordering::Relaxed) {
            return Err(ScriptError::new(
                ScriptErrorCode::Cancelled,
                "script cancelled",
            ));
        }
        if !check_json_depth(raw.get().as_bytes(), MAX_JSON_DEPTH) {
            return Err(ScriptError::new(
                ScriptErrorCode::InvalidReturn,
                "returned rows exceed maximum nesting depth",
            ));
        }
        if self.is_truncated() {
            self.truncated = true;
            return Ok(Vec::new());
        }

        let mut ready_chunks = Vec::new();
        let mut stopped_early = false;
        let mut de = serde_json::Deserializer::from_str(raw.get());
        let seed = RowArraySeed {
            collector: self,
            ready_chunks: &mut ready_chunks,
            aborted,
            stopped_early: &mut stopped_early,
        };
        if let Err(err) = seed.deserialize(&mut de)
            && !stopped_early
        {
            let msg = err.to_string();
            return Err(classify_parse_error(&msg));
        }
        Ok(ready_chunks)
    }

    pub fn finish(mut self) -> (Vec<Bytes>, Vec<ScriptColumn>, u64, u64, bool) {
        let mut chunks = Vec::new();
        if !self.buffer.is_empty() {
            chunks.push(Bytes::from(std::mem::take(&mut self.buffer)));
        }
        let columns = self
            .columns
            .into_iter()
            .map(|c| ScriptColumn {
                name: c.name,
                canonical_type: c.canonical_type,
                nullable: c.nullable,
            })
            .collect();
        (
            chunks,
            columns,
            self.row_count,
            self.result_bytes,
            self.truncated,
        )
    }

    fn push_map(
        &mut self,
        map: Map<String, Value>,
        ready_chunks: &mut Vec<Bytes>,
    ) -> Result<bool, ScriptError> {
        if self.truncated || self.row_count >= self.max_rows as u64 {
            self.truncated = true;
            return Ok(false);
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
            return Ok(false);
        }

        self.observe_columns(&map)?;
        self.row_count += 1;
        self.result_bytes += line.len() as u64;

        if !self.buffer.is_empty() && self.buffer.len() + line.len() > STREAM_CHUNK_BYTES {
            ready_chunks.push(Bytes::from(std::mem::take(&mut self.buffer)));
        }
        if line.len() > STREAM_CHUNK_BYTES {
            ready_chunks.push(Bytes::from(line));
        } else {
            self.buffer.extend_from_slice(&line);
        }

        Ok(true)
    }

    fn observe_columns(&mut self, map: &Map<String, Value>) -> Result<(), ScriptError> {
        let is_first_row = self.row_count == 0;
        self.seen_in_row.clear();
        self.seen_in_row.resize(self.columns.len(), false);

        for (key, val) in map {
            if key.len() > MAX_COLUMN_NAME_BYTES {
                return Err(ScriptError::new(
                    ScriptErrorCode::InvalidReturn,
                    "column name exceeds maximum allowed length",
                ));
            }
            if let Some(&idx) = self.col_index.get(key) {
                self.seen_in_row[idx] = true;
                match val {
                    Value::Null => self.columns[idx].nullable = true,
                    other => {
                        self.columns[idx].canonical_type =
                            merge_type(self.columns[idx].canonical_type, infer_type(other));
                    }
                }
            } else {
                if self.columns.len() >= MAX_SCRIPT_COLUMNS {
                    return Err(ScriptError::new(
                        ScriptErrorCode::InvalidReturn,
                        "script result exceeds maximum column count",
                    ));
                }
                let idx = self.columns.len();
                let inferred = infer_type(val);
                let nullable = !is_first_row || matches!(val, Value::Null);
                self.col_index.insert(key.clone(), idx);
                self.columns.push(ColumnState {
                    name: key.clone(),
                    canonical_type: inferred,
                    nullable,
                });
                self.seen_in_row.push(true);
            }
        }

        for (idx, seen) in self.seen_in_row.iter().enumerate() {
            if !seen {
                self.columns[idx].nullable = true;
            }
        }
        Ok(())
    }
}

/// Runs [`RowCollector::ingest_raw_array`] on Tokio's blocking pool so large or dense JSON rows
/// never stall an async runtime worker thread.
pub async fn ingest_raw_array_blocking(
    mut collector: RowCollector,
    raw: Box<RawValue>,
    aborted: Arc<AtomicBool>,
) -> (RowCollector, Result<Vec<Bytes>, ScriptError>) {
    tokio::task::spawn_blocking(move || {
        let res = collector.ingest_raw_array(&raw, &aborted);
        (collector, res)
    })
    .await
    .unwrap_or_else(|_| {
        (
            RowCollector::new(0, 0),
            Err(ScriptError::new(
                ScriptErrorCode::Internal,
                "row parser task failed",
            )),
        )
    })
}

fn classify_parse_error(msg: &str) -> ScriptError {
    if msg.contains("cancelled") {
        ScriptError::new(ScriptErrorCode::Cancelled, "script cancelled")
    } else if msg.contains("column") || msg.contains("cell") || msg.contains("depth") {
        ScriptError::new(ScriptErrorCode::InvalidReturn, msg.to_owned())
    } else {
        ScriptError::new(
            ScriptErrorCode::InvalidReturn,
            "script must return an array of JSON objects",
        )
    }
}

struct RowArraySeed<'a> {
    collector: &'a mut RowCollector,
    ready_chunks: &'a mut Vec<Bytes>,
    aborted: &'a AtomicBool,
    stopped_early: &'a mut bool,
}

impl<'de> DeserializeSeed<'de> for RowArraySeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for RowArraySeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON array of row objects")
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
    where
        A: SeqAccess<'de>,
    {
        loop {
            if self.aborted.load(Ordering::Relaxed) {
                return Err(de::Error::custom("script cancelled"));
            }
            if self.collector.is_truncated() {
                self.collector.mark_truncated();
                *self.stopped_early = true;
                return Err(de::Error::custom("row limit reached"));
            }
            let existing_cols = &self.collector.col_index;
            let row_seed = RowMapSeed {
                existing_cols,
                aborted: self.aborted,
            };
            match seq.next_element_seed(row_seed)? {
                None => return Ok(()),
                Some(map) => {
                    let keep_going = self
                        .collector
                        .push_map(map, self.ready_chunks)
                        .map_err(|err| de::Error::custom(err.message))?;
                    if !keep_going {
                        *self.stopped_early = true;
                        return Err(de::Error::custom("row limit reached"));
                    }
                }
            }
        }
    }
}

struct RowMapSeed<'a> {
    existing_cols: &'a HashMap<String, usize>,
    aborted: &'a AtomicBool,
}

impl<'de> DeserializeSeed<'de> for RowMapSeed<'_> {
    type Value = Map<String, Value>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for RowMapSeed<'_> {
    type Value = Map<String, Value>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON object row")
    }

    fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut map = Map::new();
        let mut new_cols = 0usize;
        let mut cells = 0usize;

        while let Some(key) = access.next_key::<String>()? {
            if self.aborted.load(Ordering::Relaxed) {
                return Err(de::Error::custom("script cancelled"));
            }
            if key.len() > MAX_COLUMN_NAME_BYTES {
                return Err(de::Error::custom(
                    "column name exceeds maximum allowed length",
                ));
            }
            if !self.existing_cols.contains_key(&key) && !map.contains_key(&key) {
                new_cols += 1;
                if self.existing_cols.len() + new_cols > MAX_SCRIPT_COLUMNS {
                    return Err(de::Error::custom(
                        "script result exceeds maximum column count",
                    ));
                }
            }
            let val = access.next_value_seed(BoundedValueSeed {
                cells: &mut cells,
                depth: 1,
                aborted: self.aborted,
            })?;
            map.insert(key, val);
        }
        Ok(map)
    }
}

struct BoundedValueSeed<'a> {
    cells: &'a mut usize,
    depth: usize,
    aborted: &'a AtomicBool,
}

impl BoundedValueSeed<'_> {
    fn count_cell<E: de::Error>(&mut self) -> Result<(), E> {
        if self.aborted.load(Ordering::Relaxed) {
            return Err(de::Error::custom("script cancelled"));
        }
        if self.depth > MAX_JSON_DEPTH {
            return Err(de::Error::custom(
                "returned row exceeds maximum nesting depth",
            ));
        }
        *self.cells += 1;
        if *self.cells > MAX_CELLS_PER_ROW {
            return Err(de::Error::custom("returned row exceeds maximum cell count"));
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for BoundedValueSeed<'_> {
    type Value = Value;

    fn deserialize<D>(mut self, deserializer: D) -> Result<Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        self.count_cell()?;
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for BoundedValueSeed<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a bounded JSON value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        self.deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(elem) = seq.next_element_seed(BoundedValueSeed {
            cells: self.cells,
            depth: self.depth + 1,
            aborted: self.aborted,
        })? {
            items.push(elem);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut obj = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            let v = map.next_value_seed(BoundedValueSeed {
                cells: self.cells,
                depth: self.depth + 1,
                aborted: self.aborted,
            })?;
            obj.insert(k, v);
        }
        Ok(Value::Object(obj))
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
