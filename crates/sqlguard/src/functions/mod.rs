//! Per-dialect allow-lists for scalar, aggregate, window, and table-valued functions.
//!
//! Any function not present on the dialect's allow-list is refused with an error
//! naming the rejected function. Only unqualified names (and `pg_catalog.<name>`
//! in PostgreSQL) with pure ASCII names are accepted.

mod duckdb;
mod mysql;
mod postgres;
mod sqlite;

use sqlparser::ast::{ObjectName, ObjectNamePart};

use crate::dialect::Dialect;

pub(crate) use postgres::{
    TSVECTOR_COLUMNS as PG_TSVECTOR_COLUMNS, is_unsafe_field_name as is_pg_unsafe_field_name,
    table_function_columns as pg_table_function_columns,
};

/// What to write instead of a refused function, where the guard can say.
pub(crate) fn way_out(dialect: Dialect, name: &str) -> Option<&'static str> {
    match dialect {
        Dialect::MySql => mysql::way_out(name),
        Dialect::PostgreSql | Dialect::Sqlite | Dialect::DuckDb => None,
    }
}

/// Extracts normalized lowercase ASCII path segments from `ObjectName`.
///
/// Returns `None` if any segment is non-identifier, empty, or contains non-ASCII
/// characters (preventing Unicode case-folding tricks such as `ſLEEP`). In
/// PostgreSQL, MySQL and MariaDB it also returns `None` for a quoted segment,
/// which those databases can resolve to a user function instead of the built-in.
pub(crate) fn normalized_function_parts(
    name: &ObjectName,
    dialect: Dialect,
) -> Option<Vec<String>> {
    if name.0.is_empty() {
        return None;
    }
    let quoting_matters = matches!(dialect, Dialect::PostgreSql | Dialect::MySql);
    name.0
        .iter()
        .map(|part| match part {
            ObjectNamePart::Identifier(ident) => {
                if ident.value.is_empty()
                    || !ident.value.is_ascii()
                    || (quoting_matters && ident.quote_style.is_some())
                {
                    return None;
                }
                Some(ident.value.to_ascii_lowercase())
            }
            ObjectNamePart::Function(_) => None,
        })
        .collect()
}

/// Formats a human-readable function name for error messages even when
/// `normalized_function_parts` rejects non-ASCII or malformed names.
pub(crate) fn display_object_name(name: &ObjectName) -> String {
    name.0
        .iter()
        .map(|part| match part {
            ObjectNamePart::Identifier(ident) => ident.value.as_str(),
            ObjectNamePart::Function(_) => "<fn>",
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn schema_is_allowed(dialect: Dialect, parts: &[String]) -> bool {
    match (dialect, parts.len()) {
        (_, 1) => true,
        (Dialect::PostgreSql, 2) => parts[0] == "pg_catalog",
        _ => false,
    }
}

/// Returns `true` when the table-valued function is on the dialect's allow-list.
pub(crate) fn is_allowed_table_function(dialect: Dialect, parts: &[String]) -> bool {
    if !schema_is_allowed(dialect, parts) {
        return false;
    }
    let Some(func_name) = parts.last().map(String::as_str) else {
        return false;
    };
    match dialect {
        Dialect::PostgreSql => postgres::is_allowed_table_function(func_name),
        Dialect::MySql => mysql::is_allowed_table_function(func_name),
        Dialect::Sqlite => sqlite::is_allowed_table_function(func_name),
        Dialect::DuckDb => duckdb::is_allowed_table_function(func_name),
    }
}

/// Returns `true` when the scalar, aggregate, or window function is on the
/// dialect's allow-list.
pub(crate) fn is_allowed_scalar_function(dialect: Dialect, parts: &[String]) -> bool {
    if !schema_is_allowed(dialect, parts) {
        return false;
    }
    let Some(func_name) = parts.last().map(String::as_str) else {
        return false;
    };
    match dialect {
        Dialect::PostgreSql => postgres::is_allowed_scalar_function(func_name),
        Dialect::MySql => mysql::is_allowed_scalar_function(func_name),
        Dialect::Sqlite => sqlite::is_allowed_scalar_function(func_name),
        Dialect::DuckDb => duckdb::is_allowed_scalar_function(func_name),
    }
}
