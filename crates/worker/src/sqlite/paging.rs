//! Which columns of a table of SQLite an index gives in the order of a preview. SQLite itself is
//! asked: a partial index, an index of an expression, another collation or another direction all
//! show as a sort in its plan.

use std::collections::HashSet;

use data2dash_protocol::worker::SqliteError;
use rusqlite::Connection;

use super::{
    query::{Tiebreak, find_tiebreakers, load_preview_columns},
    types::{ErrorStage, map_sqlite_error, quote_ident},
};

/// The columns that can be sorted, by their names in the table. Without a key none is: rows with
/// equal values then need a sort of their own.
pub fn sortable_columns(
    conn: &Connection,
    table_name: &str,
    table_type: &str,
    without_rowid: bool,
) -> Result<HashSet<String>, SqliteError> {
    let columns = load_preview_columns(conn, table_name)?;
    let key = match find_tiebreakers(conn, table_name, table_type, without_rowid, &columns)? {
        Tiebreak::Rowid(alias) => vec![alias.to_owned()],
        Tiebreak::Key(columns) => columns,
        Tiebreak::Digest(_) => return Ok(HashSet::new()),
    };
    // Only the first column of an index, or of the key of the rows, can be in order.
    let mut candidates = first_columns(conn, table_name)?;
    candidates.extend(
        columns
            .iter()
            .filter(|column| column.pk_pos == 1)
            .map(|column| column.sql_name.clone()),
    );
    Ok(candidates
        .into_iter()
        .filter(|column| gives_order(conn, table_name, column, &key))
        .collect())
}

/// The first column of each index that is a column of the table.
fn first_columns(conn: &Connection, table_name: &str) -> Result<HashSet<String>, SqliteError> {
    let mut statement = conn
        .prepare(
            "SELECT part.name FROM pragma_index_list(?1) AS list
             JOIN pragma_index_info(list.name) AS part
             WHERE part.seqno = 0 AND part.cid >= 0",
        )
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    statement
        .query_map([table_name], |row| row.get(0))
        .and_then(Iterator::collect)
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))
}

/// Whether rows come by `column` and then the key without a sort. A plan that cannot be made, for
/// example without a collation of the application, gives no order.
fn gives_order(conn: &Connection, table_name: &str, column: &str, key: &[String]) -> bool {
    let order: Vec<String> = std::iter::once(column)
        .chain(
            key.iter()
                .map(String::as_str)
                .filter(|name| *name != column),
        )
        .map(|name| format!("_t.{}", quote_ident(name)))
        .collect();
    let sql = format!(
        "EXPLAIN QUERY PLAN SELECT * FROM {} AS _t ORDER BY {}",
        quote_ident(table_name),
        order.join(", ")
    );
    let steps = conn.prepare(&sql).and_then(|mut statement| {
        statement
            .query_map([], |row| row.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()
    });
    steps.is_ok_and(|steps| !steps.iter().any(|step| step.contains("TEMP B-TREE")))
}
