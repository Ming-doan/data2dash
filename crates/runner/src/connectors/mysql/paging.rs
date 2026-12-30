//! How a preview of MySQL and MariaDB goes on by key, and what it reads of long values.

use std::collections::HashSet;

use data2dash_protocol::{
    keyset::{Condition, KeyValue, NullOrder, OrderTerm, Seek, decode_marker, encode_marker},
    preview::SOURCE_VALUE_BYTES,
};
use mysql_async::{Conn, Row, Value, prelude::Queryable};

use super::{
    query::quote_ident,
    session::{ServerKind, map_driver_error},
};
use crate::connectors::{ConnectorError, PageCursor, SortDirection, SortSpec};

/// The server sorts only the first `max_sort_length` bytes of a text, 1024 by default. A text of
/// this length always fits.
const MAX_SORTED_CHARS: u64 = 255;
/// The longest key that an index holds. An order by the key alone is read from the index.
const MAX_INDEXED_CHARS: u64 = 768;

pub struct Column {
    pub name: String,
    /// `DATA_TYPE` in lower case.
    pub data_type: String,
    pub max_chars: Option<u64>,
    pub nullable: bool,
    /// Digits after the point of a `decimal`.
    pub scale: u32,
}

impl Column {
    /// Types whose values compare in the same order as they sort, and keep every digit.
    fn keyable(&self, max_chars: u64) -> bool {
        matches!(
            self.data_type.as_str(),
            "tinyint"
                | "smallint"
                | "mediumint"
                | "int"
                | "bigint"
                | "decimal"
                | "float"
                | "double"
                | "char"
                | "varchar"
                | "binary"
                | "varbinary"
                | "date"
                | "datetime"
                | "timestamp"
                | "time"
                | "year"
                | "uuid"
                | "inet4"
                | "inet6"
        ) && self.max_chars.is_none_or(|length| length <= max_chars)
    }

    /// The parameter of a value of a marker, `None` when no marker of this column holds such a
    /// value. The server would compare it all the same, as a zero or as NULL.
    fn bind(&self, value: &KeyValue) -> Option<Value> {
        if *value == KeyValue::Null {
            return Some(Value::NULL);
        }
        match (self.data_type.as_str(), value) {
            ("tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year", value) => {
                match value {
                    KeyValue::Int(n) => Some(Value::Int(*n)),
                    KeyValue::Uint(n) => Some(Value::UInt(*n)),
                    _ => None,
                }
            }
            ("float" | "double", KeyValue::Real(text)) => text
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(Value::Double),
            ("float" | "double", _) => None,
            (data_type, KeyValue::Text(text)) => {
                let shape = match data_type {
                    "date" => shaped(text, "9999-99-99"),
                    "datetime" | "timestamp" => shaped(text, "9999-99-99 99:99:99.999999"),
                    "time" => is_time(text),
                    _ => false,
                };
                shape.then(|| Value::Bytes(text.clone().into_bytes()))
            }
            ("date" | "datetime" | "timestamp" | "time", _) => None,
            (data_type, KeyValue::Bytes(encoded)) => KeyValue::decode_bytes(encoded)
                .filter(|bytes| data_type != "decimal" || is_decimal(bytes))
                .map(Value::Bytes),
            _ => None,
        }
    }

    /// How the column is read: a long value only far enough to see that its cell has to be cut.
    pub fn select_expr(&self, name: &str) -> String {
        let quoted = quote_ident(name);
        let long = matches!(
            self.data_type.as_str(),
            "text" | "mediumtext" | "longtext" | "blob" | "mediumblob" | "longblob" | "json"
        ) || self
            .max_chars
            .is_some_and(|length| length > SOURCE_VALUE_BYTES as u64);
        if long {
            format!("LEFT(t.{quoted}, {SOURCE_VALUE_BYTES}) AS {quoted}")
        } else {
            format!("t.{quoted}")
        }
    }
}

/// Whether `text` is `pattern`, where each `9` of it stands for a digit.
fn shaped(text: &str, pattern: &str) -> bool {
    text.len() == pattern.len()
        && text.bytes().zip(pattern.bytes()).all(|(byte, expected)| {
            if expected == b'9' {
                byte.is_ascii_digit()
            } else {
                byte == expected
            }
        })
}

/// A `TIME`, which can be negative and longer than a day.
fn is_time(text: &str) -> bool {
    let text = text.strip_prefix('-').unwrap_or(text);
    text.split_once(':').is_some_and(|(hours, rest)| {
        hours.len() >= 2
            && hours.bytes().all(|byte| byte.is_ascii_digit())
            && shaped(rest, "99:99.999999")
    })
}

fn is_decimal(text: &[u8]) -> bool {
    let digits = |part: &[u8]| !part.is_empty() && part.iter().all(u8::is_ascii_digit);
    let text = text.strip_prefix(b"-").unwrap_or(text);
    let mut parts = text.splitn(2, |byte| *byte == b'.');
    parts.next().is_some_and(digits) && parts.next().is_none_or(digits)
}

pub fn invalid_cursor() -> ConnectorError {
    ConnectorError::invalid_config("invalid page cursor")
}

/// One column of one index, as `information_schema.STATISTICS` lists it.
pub struct IndexPart {
    index: String,
    /// `None` for an expression.
    column: Option<String>,
    unique: bool,
    whole: bool,
    /// From small to large, in a B-tree that the optimizer may use.
    ordered: bool,
}

impl IndexPart {
    /// Reads a row of `SELECT *`. The two servers name a hidden index in two ways.
    pub fn read(row: &Row) -> Self {
        let text = |name: &str| row.get::<Option<String>, &str>(name).flatten();
        Self {
            index: text("INDEX_NAME").unwrap_or_default(),
            column: text("COLUMN_NAME"),
            unique: row.get::<i64, &str>("NON_UNIQUE") == Some(0),
            whole: row.get::<Option<u64>, &str>("SUB_PART").flatten().is_none(),
            ordered: text("INDEX_TYPE").as_deref() == Some("BTREE")
                && text("COLLATION").as_deref() == Some("A")
                && text("IS_VISIBLE").as_deref() != Some("NO")
                && text("IGNORED").as_deref() != Some("YES"),
        }
    }
}

/// The indexes of one table: the primary key first, each one in the order of its columns.
pub async fn index_parts(
    conn: &mut Conn,
    db_name: &str,
    table_name: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<IndexPart>, ConnectorError> {
    let rows: Vec<Row> = conn
        .exec(
            "SELECT * FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY INDEX_NAME <> 'PRIMARY', INDEX_NAME, SEQ_IN_INDEX",
            (db_name, table_name),
        )
        .await
        .map_err(|e| map_driver_error(e, cancelled()))?;
    Ok(rows.iter().map(IndexPart::read).collect())
}

/// The columns of the primary key in the order of the key, or else of the first unique index whose
/// columns cannot be NULL. Empty when nothing tells all rows apart, as for a view.
pub fn row_key(parts: &[IndexPart], columns: &[Column]) -> Vec<String> {
    parts
        .chunk_by(|a, b| a.index == b.index)
        .filter(|index| index[0].unique)
        .find_map(|index| {
            index
                .iter()
                .map(|part| {
                    let name = part.column.as_ref().filter(|_| part.whole)?;
                    columns
                        .iter()
                        .any(|c| c.name == *name && !c.nullable)
                        .then(|| name.clone())
                })
                .collect::<Option<Vec<String>>>()
        })
        .unwrap_or_default()
}

/// The columns in which no two rows are equal: a sort by one of them needs no key to break ties.
pub fn unique_columns(parts: &[IndexPart], columns: &[Column]) -> HashSet<String> {
    parts
        .chunk_by(|a, b| a.index == b.index)
        .filter_map(|index| match index {
            [part] if part.unique && part.whole && part.ordered => part.column.clone(),
            _ => None,
        })
        .filter(|name| {
            columns.iter().any(|c| {
                c.name == *name
                    && !c.nullable
                    && c.max_chars.is_none_or(|max| max <= MAX_SORTED_CHARS)
            })
        })
        .collect()
}

/// The columns whose rows an index gives in the order of a preview. That is a unique column, or
/// else the first column of a whole B-tree index whose other columns, if it has some, are the
/// next columns of the key: the order is by the column, then by the key. The server adds the rest
/// of the key to the end of an index, but MariaDB does not plan with that for a unique index.
pub fn sortable(
    parts: &[IndexPart],
    key: &[String],
    columns: &[Column],
    kind: ServerKind,
) -> HashSet<String> {
    // Without a key, or with one too long to sort by, ties need a sort of their own.
    let too_long = |name: &String| {
        columns
            .iter()
            .any(|c| c.name == *name && c.max_chars.is_some_and(|max| max > MAX_SORTED_CHARS))
    };
    if key.is_empty() || key.iter().any(too_long) {
        return HashSet::new();
    }
    let by_key = parts
        .chunk_by(|a, b| a.index == b.index)
        .filter(|index| index.iter().all(|part| part.whole && part.ordered))
        .filter_map(|index| {
            let mut names = index.iter().map(|part| part.column.as_ref());
            let first = names.next()??;
            let mut rest_of_key = key.iter().filter(|name| *name != first);
            let in_order = names.all(|name| name.is_some() && name == rest_of_key.next());
            let extended =
                kind == ServerKind::MySql || !index[0].unique || rest_of_key.next().is_none();
            (in_order && extended).then(|| first.clone())
        });
    by_key.chain(unique_columns(parts, columns)).collect()
}

/// One range of the rows of a page: its `WHERE`, its parameters, and the first term of the order
/// that it needs. The server sorts a range of NULLs when the column of the NULLs stays in it.
#[derive(Default)]
pub struct RangeSql {
    pub where_sql: String,
    pub params: Vec<Value>,
    pub order_from: usize,
}

/// The order of pages that go on by key: the chosen sort, then the key.
pub struct Keyset<'a> {
    order: Vec<OrderTerm>,
    columns: Vec<&'a Column>,
}

impl<'a> Keyset<'a> {
    /// `None` when there is no key, or a column of the order cannot be compared exactly. With
    /// `total` the sort alone tells all rows apart, so the key is not part of the order.
    pub fn new(
        sort: &[SortSpec],
        key: &[String],
        columns: &'a [Column],
        total: bool,
    ) -> Option<Self> {
        if key.is_empty() {
            return None;
        }
        let max_chars = if sort.is_empty() {
            MAX_INDEXED_CHARS
        } else {
            MAX_SORTED_CHARS
        };
        let mut order: Vec<OrderTerm> = sort
            .iter()
            .map(|spec| OrderTerm {
                column: spec.column.clone(),
                descending: spec.direction == SortDirection::Desc,
                nullable: columns.iter().any(|c| c.name == spec.column && c.nullable),
            })
            .collect();
        // Ties go the way of the sort, as the end of an index does.
        let descending = order.first().is_some_and(|term| term.descending);
        for name in key.iter().filter(|_| !total) {
            if !order.iter().any(|term| term.column == *name) {
                order.push(OrderTerm {
                    column: name.clone(),
                    descending,
                    nullable: false,
                });
            }
        }
        let columns = order
            .iter()
            .map(|term| {
                columns
                    .iter()
                    .find(|c| c.name == term.column && c.keyable(max_chars))
            })
            .collect::<Option<_>>()?;
        Some(Self { order, columns })
    }

    pub fn column_names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(|term| term.column.as_str())
    }

    pub fn order_clauses(&self) -> Vec<String> {
        self.order
            .iter()
            .map(|term| {
                let direction = if term.descending { "DESC" } else { "ASC" };
                format!("t.{} {direction}", quote_ident(&term.column))
            })
            .collect()
    }

    /// The ranges after a marker, with the parameters in the order of the text.
    pub fn after(&self, token: &str) -> Result<Vec<RangeSql>, ConnectorError> {
        let values = decode_marker(token, &self.order).ok_or_else(invalid_cursor)?;
        let bound: Vec<Value> = values
            .iter()
            .zip(&self.columns)
            .map(|(value, column)| column.bind(value))
            .collect::<Option<_>>()
            .ok_or_else(invalid_cursor)?;
        let quoted: Vec<String> = self
            .order
            .iter()
            .map(|term| format!("t.{}", quote_ident(&term.column)))
            .collect();
        let ranges = Condition {
            columns: &quoted,
            order: &self.order,
            values: &values,
            nulls: NullOrder::First,
            seek: Seek::Either,
        }
        .ranges(|index, _| {
            let column = self.columns[index];
            // A decimal compared with a text would be compared as a floating point number.
            if column.data_type == "decimal" {
                format!("CAST(? AS DECIMAL(65, {}))", column.scale)
            } else {
                "?".to_owned()
            }
        });
        Ok(ranges
            .into_iter()
            .map(|range| RangeSql {
                where_sql: format!(" WHERE {}", range.condition),
                params: range
                    .terms
                    .iter()
                    .map(|&index| bound[index].clone())
                    .collect(),
                order_from: range.order_from,
            })
            .collect())
    }

    /// The marker after a row. `values` are the values of the columns of the order.
    pub fn marker(&self, values: &[Value]) -> Option<PageCursor> {
        let values = values
            .iter()
            .zip(&self.columns)
            .map(|(value, column)| {
                Some(match value {
                    Value::NULL => KeyValue::Null,
                    Value::Int(n) => KeyValue::Int(*n),
                    Value::UInt(n) => KeyValue::Uint(*n),
                    Value::Float(f) => KeyValue::Real(f64::from(*f).to_string()),
                    Value::Double(f) => KeyValue::Real(f.to_string()),
                    Value::Bytes(bytes) => KeyValue::bytes(bytes),
                    Value::Date(year, month, day, hour, minute, second, micros) => {
                        let date = format!("{year:04}-{month:02}-{day:02}");
                        KeyValue::Text(if column.data_type == "date" {
                            date
                        } else {
                            format!("{date} {hour:02}:{minute:02}:{second:02}.{micros:06}")
                        })
                    }
                    Value::Time(negative, days, hours, minutes, seconds, micros) => {
                        let sign = if *negative { "-" } else { "" };
                        let hours = u64::from(*days) * 24 + u64::from(*hours);
                        KeyValue::Text(format!(
                            "{sign}{hours:02}:{minutes:02}:{seconds:02}.{micros:06}"
                        ))
                    }
                })
            })
            .collect::<Option<_>>()?;
        Some(PageCursor::Keyset(encode_marker(&self.order, values)))
    }
}
