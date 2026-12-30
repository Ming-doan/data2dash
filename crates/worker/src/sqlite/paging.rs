//! The sorted pages of a preview of SQLite. SQLite itself is asked which columns an index gives
//! in order: a partial index, an index of an expression, another collation or another direction
//! all show as a sort in its plan.

use std::collections::HashSet;

use data2dash_protocol::{
    keyset::{Condition, KeyValue, NullOrder, OrderTerm, Seek},
    worker::SqliteError,
};
use rusqlite::{
    Connection,
    types::{Value, ValueRef},
};

use super::{
    query::{PreviewCol, Tiebreak, find_tiebreakers, load_preview_columns},
    types::{ErrorStage, map_sqlite_error, quote_ident},
};

pub fn key_value(value: ValueRef<'_>) -> KeyValue {
    match value {
        ValueRef::Null => KeyValue::Null,
        ValueRef::Integer(n) => KeyValue::Int(n),
        ValueRef::Real(f) => KeyValue::Real(f.to_string()),
        ValueRef::Text(bytes) => KeyValue::raw_text(bytes),
        ValueRef::Blob(bytes) => KeyValue::bytes(bytes),
    }
}

/// Whether a row can hold `value` in `column`. A column of SQLite holds most kinds, whatever its
/// type says. Text affinity turns numbers into text, and real affinity turns whole numbers into
/// reals. A name that no column has, and `rowid`, stand for the rowid.
pub fn marker_holds(
    columns: &[PreviewCol],
    rowid: Option<&str>,
    column: &str,
    value: &KeyValue,
) -> bool {
    match value {
        // No value of SQLite is NaN, and none is a number of 64 bits without a sign.
        KeyValue::Uint(_) => return false,
        KeyValue::Real(text) if !text.parse::<f64>().is_ok_and(|number| !number.is_nan()) => {
            return false;
        }
        _ => {}
    }
    let found = columns
        .iter()
        .find(|c| c.sql_name == column)
        .filter(|_| rowid != Some(column));
    let Some(column) = found else {
        return matches!(value, KeyValue::Int(_));
    };
    // The rules of SQLite for the affinity of a declared type.
    let declared = column.data_type.to_ascii_uppercase();
    let has = |names: &[&str]| names.iter().any(|name| declared.contains(name));
    if has(&["INT"]) {
        true
    } else if has(&["CHAR", "CLOB", "TEXT"]) {
        !matches!(value, KeyValue::Int(_) | KeyValue::Real(_))
    } else if !has(&["BLOB"]) && has(&["REAL", "FLOA", "DOUB"]) {
        !matches!(value, KeyValue::Int(_))
    } else {
        true
    }
}

/// The `WHERE` of each range after a marker, with its parameters, numbered from 3. In an index
/// that ends with the rowid, SQLite seeks by neither a row value nor an `OR`.
pub fn ranges_after(
    columns: &[String],
    order: &[OrderTerm],
    values: &[KeyValue],
) -> Option<Vec<(String, Vec<Value>)>> {
    let bound: Vec<(Value, bool)> = values
        .iter()
        .map(|value| {
            Some(match value {
                KeyValue::Null => (Value::Null, false),
                KeyValue::Int(n) => (Value::Integer(*n), false),
                KeyValue::Uint(n) => (Value::Integer(i64::try_from(*n).ok()?), false),
                KeyValue::Real(text) => (Value::Real(text.parse().ok()?), false),
                KeyValue::Text(text) => (Value::Text(text.clone()), false),
                KeyValue::Bytes(encoded) => (Value::Blob(KeyValue::decode_bytes(encoded)?), false),
                KeyValue::RawText(encoded) => (Value::Blob(KeyValue::decode_bytes(encoded)?), true),
            })
        })
        .collect::<Option<_>>()?;
    let ranges = Condition {
        columns,
        order,
        values,
        nulls: NullOrder::First,
        seek: Seek::Ranges,
    }
    .ranges(|index, place| {
        let number = 3 + place;
        if bound[index].1 {
            format!("CAST(?{number} AS TEXT)")
        } else {
            format!("?{number}")
        }
    });
    Some(
        ranges
            .into_iter()
            .map(|range| {
                let params = range
                    .terms
                    .iter()
                    .map(|&index| bound[index].0.clone())
                    .collect();
                (format!(" WHERE {}", range.condition), params)
            })
            .collect(),
    )
}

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

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    use data2dash_protocol::worker::StreamMarker;
    use rusqlite::Connection;
    use serde_json::Value;

    use super::super::query::stream_page_inner;

    /// Where a late page is read: in the middle, and where the values meet the rows without one.
    const STOPS: [usize; 4] = [9_950, 20_000, 29_950, 39_800];
    /// The most steps of the machine of SQLite that a page of 100 may take. A row takes about 20,
    /// so this is far below a walk over the table of 40,000 rows.
    const STEPS_FOR_A_PAGE: u64 = 10_000;

    /// The ids of a page and, when there are more rows, the marker of its last one.
    fn page(
        conn: &Connection,
        sort: (&str, bool),
        limit: u32,
        after: Option<&str>,
    ) -> (Vec<i64>, Option<String>) {
        let sort = [(sort.0.to_owned(), sort.1)];
        let mut out = Vec::new();
        // One row more than the page tells whether there is a next one.
        stream_page_inner(conn, "late", 0, limit + 1, &sort, true, after, &mut out)
            .unwrap()
            .unwrap();
        let (mut ids, mut markers) = (Vec::new(), Vec::new());
        for line in out.split(|byte| *byte == b'\n') {
            if line.starts_with(b"[") {
                let row: Vec<Value> = serde_json::from_slice(line).unwrap();
                ids.push(row[0].as_str().unwrap().parse().unwrap());
            } else if let Ok(line) = serde_json::from_slice::<StreamMarker>(line) {
                markers.push(line.marker);
            }
        }
        let more = ids.len() > limit as usize;
        ids.truncate(limit as usize);
        let next = more.then(|| markers[ids.len() - 1].clone());
        (ids, next)
    }

    #[test]
    fn a_late_sorted_page_takes_about_the_steps_of_its_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE late (id INTEGER PRIMARY KEY, grp INTEGER NOT NULL, mark INTEGER);
             WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 40000)
             INSERT INTO late SELECT n, n % 8, CASE WHEN n % 4 <> 0 THEN n % 101 END FROM r;
             CREATE INDEX late_grp ON late (grp);
             CREATE INDEX late_mark ON late (mark);",
        )
        .unwrap();

        let cases = [
            ("grp", false),
            ("grp", true),
            ("mark", false),
            ("mark", true),
        ];
        for (column, descending) in cases {
            let case = format!("{column} descending={descending}");
            let way = if descending { "DESC" } else { "ASC" };
            let expected: Vec<i64> = conn
                .prepare(&format!(
                    "SELECT id FROM late ORDER BY {column} {way}, id {way}"
                ))
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();

            let mut ids = Vec::new();
            let mut markers = Vec::new();
            let mut after: Option<String> = None;
            loop {
                let stop = STOPS.iter().find(|stop| **stop > ids.len());
                let limit = stop.map_or(1000, |stop| 1000.min(stop - ids.len()));
                let limit = u32::try_from(limit).unwrap();
                let (found, next) = page(&conn, (column, descending), limit, after.as_deref());
                ids.extend(found);
                let Some(next) = next else { break };
                if STOPS.contains(&ids.len()) {
                    markers.push(next.clone());
                }
                after = Some(next);
            }
            for (stop, marker) in STOPS.iter().zip(&markers) {
                let steps = Arc::new(AtomicU64::new(0));
                let counter = Arc::clone(&steps);
                conn.progress_handler(
                    1,
                    Some(move || {
                        counter.fetch_add(1, Ordering::Relaxed);
                        false
                    }),
                )
                .unwrap();
                let (found, _) = page(&conn, (column, descending), 100, Some(marker));
                conn.progress_handler(1, None::<fn() -> bool>).unwrap();
                let steps = steps.load(Ordering::Relaxed);
                assert_eq!(found.len(), 100);
                println!("{case} after {stop}: {steps} steps");
                assert!(
                    steps <= STEPS_FOR_A_PAGE,
                    "{case}: the page after {stop} rows took {steps} steps"
                );
            }
            let differs = ids.iter().zip(&expected).position(|(a, b)| a != b);
            assert_eq!(differs, None, "{case}: the rows differ from one query");
            assert_eq!(ids.len(), expected.len(), "{case}: rows lost or repeated");
        }
    }
}
