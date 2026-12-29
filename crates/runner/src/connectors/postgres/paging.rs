//! How a preview of PostgreSQL goes on by key, and what it reads of long values.

use data2dash_protocol::{
    keyset::{Condition, KeyValue, NullOrder, OrderTerm, decode_marker, encode_marker},
    preview::SOURCE_VALUE_BYTES,
};
use tokio_postgres::types::{Kind, Type};

use super::types::is_directly_decodable;
use crate::connectors::{ConnectorError, PageCursor, SortDirection, SortSpec};

/// A column of the table that the login may read.
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
}

/// The order of pages that go on by key: the chosen sort, then the key.
pub struct Keyset {
    order: Vec<OrderTerm>,
    /// The type of each term, as the catalog of the database names it.
    types: Vec<String>,
}

pub fn invalid_cursor() -> ConnectorError {
    ConnectorError::invalid_config("invalid page cursor")
}

impl Keyset {
    /// `None` without a key: nothing tells all rows apart.
    pub fn new(sort: &[SortSpec], key: &[String], columns: &[Column]) -> Option<Self> {
        if key.is_empty() {
            return None;
        }
        let mut order: Vec<OrderTerm> = sort
            .iter()
            .map(|spec| OrderTerm {
                column: spec.column.clone(),
                descending: spec.direction == SortDirection::Desc,
                nullable: !columns
                    .iter()
                    .any(|column| column.name == spec.column && column.not_null),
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
        let types = order
            .iter()
            .map(|term| {
                columns
                    .iter()
                    .find(|column| column.name == term.column)
                    .map(|column| column.data_type.clone())
            })
            .collect::<Option<_>>()?;
        Some(Self { order, types })
    }

    pub fn order_clause(&self, quote: impl Fn(&str) -> String) -> String {
        let parts: Vec<String> = self
            .order
            .iter()
            .map(|term| {
                let direction = if term.descending { "DESC" } else { "ASC" };
                format!("t.{} {direction}", quote(&term.column))
            })
            .collect();
        format!(" ORDER BY {}", parts.join(", "))
    }

    /// The key of each row as text, read beside the cells.
    pub fn key_exprs(&self, quote: impl Fn(&str) -> String) -> impl Iterator<Item = String> {
        self.order
            .iter()
            .map(move |term| format!("t.{}::text", quote(&term.column)))
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// The condition after a marker and its parameters, numbered from `first`.
    pub fn after(
        &self,
        cursor: &PageCursor,
        first: usize,
        quote: impl Fn(&str) -> String,
    ) -> Result<(String, Vec<Option<String>>), ConnectorError> {
        let PageCursor::Keyset(token) = cursor else {
            return Ok((String::new(), Vec::new()));
        };
        let values = decode_marker(token, &self.order).ok_or_else(invalid_cursor)?;
        if !values
            .iter()
            .all(|value| matches!(value, KeyValue::Null | KeyValue::Text(_)))
        {
            return Err(invalid_cursor());
        }
        let columns: Vec<String> = self
            .order
            .iter()
            .map(|term| format!("t.{}", quote(&term.column)))
            .collect();
        let mut params = Vec::new();
        let condition = Condition {
            columns: &columns,
            order: &self.order,
            values: &values,
            nulls: NullOrder::Last,
            row_values: true,
        }
        .sql(|index| {
            params.push(match &values[index] {
                KeyValue::Text(text) => Some(text.clone()),
                _ => None,
            });
            let number = first + params.len() - 1;
            format!("${number}::text::{}", self.types[index])
        });
        Ok((format!(" WHERE {condition}"), params))
    }

    /// The marker after a row with this key.
    pub fn marker(&self, key: Vec<Option<String>>) -> PageCursor {
        let values = key
            .into_iter()
            .map(|value| value.map_or(KeyValue::Null, KeyValue::Text))
            .collect();
        PageCursor::Keyset(encode_marker(&self.order, values))
    }
}

/// How a column is read when its values can be long: only far enough to see that the cell has to
/// be cut. `None` reads the value as it is.
pub fn short_expr(ty: &Type, column: &str) -> Option<String> {
    let text = || Some(format!("left({column}::text, {SOURCE_VALUE_BYTES})"));
    match ty.kind() {
        Kind::Domain(base) => short_expr(base, column),
        Kind::Enum(_) | Kind::Array(_) => None,
        _ => match *ty {
            Type::TEXT | Type::VARCHAR | Type::XML | Type::UNKNOWN | Type::JSON | Type::JSONB => {
                text()
            }
            Type::BYTEA => Some(format!(
                "substring({column} from 1 for {SOURCE_VALUE_BYTES})"
            )),
            _ if ty.name() == "citext" || !is_directly_decodable(ty) => text(),
            _ => None,
        },
    }
}
