//! How a preview of MySQL and MariaDB goes on by key, and what it reads of long values.

use data2dash_protocol::{
    keyset::{Condition, KeyValue, NullOrder, OrderTerm, decode_marker, encode_marker},
    preview::SOURCE_VALUE_BYTES,
};
use mysql_async::{Conn, Value, prelude::Queryable};

use super::{query::quote_ident, session::map_driver_error};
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

pub fn invalid_cursor() -> ConnectorError {
    ConnectorError::invalid_config("invalid page cursor")
}

/// The columns of the primary key in the order of the key, or else of the first unique index whose
/// columns cannot be NULL. Empty when nothing tells all rows apart, as for a view.
pub async fn find_row_key(
    conn: &mut Conn,
    db_name: &str,
    table_name: &str,
    columns: &[Column],
    cancelled: impl Fn() -> bool,
) -> Result<Vec<String>, ConnectorError> {
    let parts: Vec<(String, Option<String>, Option<u64>)> = conn
        .exec(
            "SELECT INDEX_NAME, COLUMN_NAME, SUB_PART
             FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND NON_UNIQUE = 0
             ORDER BY INDEX_NAME <> 'PRIMARY', INDEX_NAME, SEQ_IN_INDEX",
            (db_name, table_name),
        )
        .await
        .map_err(|e| map_driver_error(e, cancelled()))?;
    Ok(parts
        .chunk_by(|a, b| a.0 == b.0)
        .find_map(|index| {
            index
                .iter()
                .map(|(_, column, prefix)| {
                    let name = column.as_ref().filter(|_| prefix.is_none())?;
                    columns
                        .iter()
                        .any(|c| c.name == *name && !c.nullable)
                        .then(|| name.clone())
                })
                .collect::<Option<Vec<String>>>()
        })
        .unwrap_or_default())
}

/// The order of pages that go on by key: the chosen sort, then the key.
pub struct Keyset<'a> {
    order: Vec<OrderTerm>,
    columns: Vec<&'a Column>,
}

impl<'a> Keyset<'a> {
    /// `None` when there is no key, or a column of the order cannot be compared exactly.
    pub fn new(sort: &[SortSpec], key: &[String], columns: &'a [Column]) -> Option<Self> {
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
        for name in key {
            if !order.iter().any(|term| term.column == *name) {
                order.push(OrderTerm {
                    column: name.clone(),
                    descending: false,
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

    /// The condition after a marker, with its parameters in the order of the text.
    pub fn after(&self, token: &str) -> Result<(String, Vec<Value>), ConnectorError> {
        let values = decode_marker(token, &self.order).ok_or_else(invalid_cursor)?;
        let bound: Vec<Value> = values
            .iter()
            .map(|value| {
                Some(match value {
                    KeyValue::Null => Value::NULL,
                    KeyValue::Int(n) => Value::Int(*n),
                    KeyValue::Uint(n) => Value::UInt(*n),
                    KeyValue::Real(text) => Value::Double(text.parse().ok()?),
                    KeyValue::Text(text) => Value::Bytes(text.clone().into_bytes()),
                    KeyValue::Bytes(encoded) | KeyValue::RawText(encoded) => {
                        Value::Bytes(KeyValue::decode_bytes(encoded)?)
                    }
                })
            })
            .collect::<Option<_>>()
            .ok_or_else(invalid_cursor)?;
        let quoted: Vec<String> = self
            .order
            .iter()
            .map(|term| format!("t.{}", quote_ident(&term.column)))
            .collect();
        let mut params = Vec::new();
        let condition = Condition {
            columns: &quoted,
            order: &self.order,
            values: &values,
            nulls: NullOrder::First,
            row_values: false,
        }
        .sql(|index| {
            params.push(bound[index].clone());
            let column = self.columns[index];
            // A decimal compared with a text would be compared as a floating point number.
            if column.data_type == "decimal" {
                format!("CAST(? AS DECIMAL(65, {}))", column.scale)
            } else {
                "?".to_owned()
            }
        });
        Ok((format!(" WHERE {condition}"), params))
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
