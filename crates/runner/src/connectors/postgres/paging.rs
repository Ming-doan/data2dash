//! How a preview of PostgreSQL goes on by key, and what it reads of long values.

use data2dash_protocol::{
    keyset::{Condition, KeyValue, NullOrder, OrderTerm, Seek, decode_marker, encode_marker},
    preview::SOURCE_VALUE_BYTES,
};
use tokio_postgres::{
    Transaction,
    types::{Kind, Type},
};

use super::{tls::map_driver_error, types::is_directly_decodable};
use crate::connectors::{ConnectorError, PageCursor, SortDirection, SortSpec};

/// The columns whose rows an index gives in order, so that the preview can sort by them: the first
/// column of a whole, valid B-tree index on the column itself, with the collation of the column and
/// the ordering of its type. A table with child tables has rows that its indexes do not hold.
pub const ORDERED_COLUMNS: &str = "
    SELECT i.indrelid, i.indkey[0] AS attnum
    FROM pg_index i
    JOIN pg_class t ON t.oid = i.indrelid
    JOIN pg_class x ON x.oid = i.indexrelid
    JOIN pg_am method ON method.oid = x.relam
    JOIN pg_attribute k ON k.attrelid = i.indrelid AND k.attnum = i.indkey[0]
    JOIN pg_opclass o ON o.oid = i.indclass[0]
    WHERE method.amname = 'btree'
      AND i.indisvalid AND i.indisready AND i.indislive
      AND i.indpred IS NULL
      AND i.indcollation[0] = k.attcollation
      AND i.indoption[0] IN (0, 3)
      AND NOT (t.relkind = 'r' AND t.relhassubclass)
      AND EXISTS (SELECT FROM pg_opclass d WHERE d.opcfamily = o.opcfamily AND d.opcdefault)";

/// Whether an index gives the order of the column now.
pub async fn sortable(
    tx: &Transaction<'_>,
    table_oid: u32,
    column: &str,
) -> Result<bool, ConnectorError> {
    let sql = format!(
        "SELECT EXISTS (
             SELECT FROM ({ORDERED_COLUMNS}) ordered
             JOIN pg_attribute a ON a.attrelid = ordered.indrelid AND a.attnum = ordered.attnum
             WHERE ordered.indrelid = $1 AND a.attname = $2
         )"
    );
    let row = tx
        .query_one(&sql, &[&table_oid, &column])
        .await
        .map_err(|err| map_driver_error(&err))?;
    Ok(row.get(0))
}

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

/// The `WHERE` of one range of rows, with its parameters.
pub type RangeSql = (String, Vec<Option<String>>);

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
        // Ties go the way of the sort, so that an index on the sort column and the key can be
        // read from either end.
        let descending = order.first().is_some_and(|term| term.descending);
        for name in key {
            if !order.iter().any(|term| term.column == *name) {
                order.push(OrderTerm {
                    column: name.clone(),
                    descending,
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

    /// The `WHERE` of each range after a marker with its parameters, numbered from `first`.
    pub fn after(
        &self,
        token: &str,
        first: usize,
        quote: impl Fn(&str) -> String,
    ) -> Result<Vec<RangeSql>, ConnectorError> {
        let values = decode_marker(token, &self.order).ok_or_else(invalid_cursor)?;
        let values: Vec<Option<String>> = values
            .into_iter()
            .map(|value| match value {
                KeyValue::Null => Ok(None),
                KeyValue::Text(text) => Ok(Some(text)),
                _ => Err(invalid_cursor()),
            })
            .collect::<Result<_, _>>()?;
        let columns: Vec<String> = self
            .order
            .iter()
            .map(|term| format!("t.{}", quote(&term.column)))
            .collect();
        let kinds: Vec<KeyValue> = values
            .iter()
            .map(|value| value.clone().map_or(KeyValue::Null, KeyValue::Text))
            .collect();
        let ranges = Condition {
            columns: &columns,
            order: &self.order,
            values: &kinds,
            nulls: NullOrder::Last,
            seek: Seek::RowValues,
        }
        .ranges(|index, place| format!("${}::text::{}", first + place, self.types[index]));
        Ok(ranges
            .into_iter()
            .map(|range| {
                let params = range
                    .terms
                    .iter()
                    .map(|&index| values[index].clone())
                    .collect();
                (format!(" WHERE {}", range.condition), params)
            })
            .collect())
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
