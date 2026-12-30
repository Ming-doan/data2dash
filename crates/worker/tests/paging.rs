//! The pages of the preview of SQLite: which columns can be sorted, and what a page reads.

mod support;

use std::path::Path;

use data2dash_protocol::worker::{Job, SqliteErrorKind};
use rusqlite::Connection;
use serde_json::{Value, json};
use support::{Folder, Reply};

fn seed(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

/// The columns of `table` that the catalog offers to sort.
fn sortable(folder: &Folder, path: &Path, table: &str) -> Vec<String> {
    let reply = folder.run(Job::SqliteDiscover {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        timeout_ms: 5_000,
    });
    let Reply::SqliteDiscovered(found) = reply else {
        panic!("discover failed: {reply:?}");
    };
    let table = found.tables.into_iter().find(|t| t.name == table).unwrap();
    table
        .columns
        .into_iter()
        .filter(|column| column.is_indexed)
        .map(|column| column.name)
        .collect()
}

/// Asks for a page as the browser does, and says whether the sort was refused.
fn refused(folder: &Folder, path: &Path, table: &str, column: &str) -> bool {
    let reply = folder.run(Job::SqlitePage {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        table: table.to_owned(),
        offset: 0,
        limit: 10,
        by_index: true,
        sort: vec![(column.to_owned(), false)],
        after: None,
        timeout_ms: 5_000,
    });
    match reply {
        Reply::SqliteRows(_) => false,
        Reply::SqliteError(error) => {
            assert_eq!(error.kind, SqliteErrorKind::SortNotAllowed, "{error:?}");
            true
        }
        other => panic!("unexpected: {other:?}"),
    }
}

/// Whether SQLite has to sort the rows for this query.
fn sorts_all(path: &Path, sql: &str) -> bool {
    let conn = Connection::open(path).unwrap();
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let steps: Vec<String> = statement
        .query_map([], |row| row.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    steps.iter().any(|step| step.contains("TEMP B-TREE"))
}

#[test]
fn only_a_column_that_an_index_orders_is_sorted() {
    let folder = Folder::new();
    let db = folder.path().join("data/sorts.sqlite");
    seed(
        &db,
        "CREATE TABLE sorts (
             id INTEGER PRIMARY KEY, single INT, lead_col INT, second INT, follow INT, partly INT,
             lowered TEXT, folded TEXT, downward INT, alone INT UNIQUE, plain INT
         );
         CREATE INDEX single_index ON sorts (single);
         CREATE INDEX lead_index ON sorts (lead_col, second);
         CREATE INDEX follow_index ON sorts (follow, id);
         CREATE INDEX partly_index ON sorts (partly) WHERE partly > 100;
         CREATE INDEX lowered_index ON sorts (lower(lowered));
         CREATE INDEX folded_index ON sorts (folded COLLATE NOCASE);
         CREATE INDEX downward_index ON sorts (downward DESC);
         CREATE TABLE pairs (a TEXT, b INT, c INT, d INT, PRIMARY KEY (a, b)) WITHOUT ROWID;
         CREATE INDEX pairs_c ON pairs (c);
         CREATE INDEX pairs_d ON pairs (d, b);
         CREATE VIEW seen AS SELECT * FROM sorts;",
    );

    // An index on two columns gives the order only when the second one is the key.
    let expected = ["id", "single", "follow", "alone"];
    assert_eq!(sortable(&folder, &db, "sorts"), expected);
    assert_eq!(sortable(&folder, &db, "pairs"), ["a", "c"]);
    assert_eq!(sortable(&folder, &db, "seen"), [""; 0]);

    for name in [
        "id", "single", "lead_col", "second", "follow", "partly", "lowered", "folded", "downward",
        "alone", "plain",
    ] {
        let sql = format!("SELECT * FROM sorts ORDER BY {name}, _rowid_");
        assert_eq!(
            sorts_all(&db, &sql),
            !expected.contains(&name),
            "the planner: {name}"
        );
        assert_eq!(
            refused(&folder, &db, "sorts", name),
            !expected.contains(&name),
            "the worker: {name}"
        );
    }
    for name in ["a", "b", "c", "d"] {
        assert_eq!(
            refused(&folder, &db, "pairs", name),
            !["a", "c"].contains(&name),
            "{name}"
        );
    }
    assert!(refused(&folder, &db, "seen", "id"));

    // The catalog still offers the column. The worker looks again.
    seed(&db, "DROP INDEX single_index");
    assert!(refused(&folder, &db, "sorts", "single"));
}

fn page(
    folder: &Folder,
    path: &Path,
    sort: (&str, bool),
    offset: u64,
    after: Option<String>,
) -> (Reply, Option<String>) {
    folder.sqlite_page(Job::SqlitePage {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        table: "typed".to_owned(),
        offset,
        limit: 1,
        by_index: true,
        sort: vec![(sort.0.to_owned(), sort.1)],
        after,
        timeout_ms: 5_000,
    })
}

fn assert_refused_cursor(reply: Reply, case: &str) {
    match reply {
        Reply::SqliteError(error) => {
            assert_eq!(
                error.kind,
                SqliteErrorKind::InvalidConfig,
                "{case}: {error:?}"
            );
        }
        other => panic!("{case}: taken: {other:?}"),
    }
}

#[test]
fn a_cursor_that_no_page_made_is_refused() {
    let folder = Folder::new();
    let db = folder.path().join("data/typed.sqlite");
    // A column of SQLite holds other kinds than its type says, and pages go over them.
    seed(
        &db,
        "CREATE TABLE typed (id INTEGER PRIMARY KEY, name TEXT, score REAL, n INTEGER, x);
         INSERT INTO typed VALUES
             (1, 'a', 9e999, 'many', 1), (2, x'00', -9e999, 2.5, 'one'),
             (3, NULL, NULL, NULL, x'01'), (4, CAST(x'ff' AS TEXT), 0, 7, 2.5);
         CREATE INDEX typed_name ON typed (name);
         CREATE INDEX typed_score ON typed (score);
         CREATE INDEX typed_n ON typed (n);
         CREATE INDEX typed_x ON typed (x);",
    );

    for column in ["id", "name", "score", "n", "x"] {
        for descending in [false, true] {
            let mut after = None;
            let mut rows = 0;
            loop {
                let (reply, next) = page(&folder, &db, (column, descending), 0, after.take());
                let Reply::SqliteRows(found) = reply else {
                    panic!("{column}: {reply:?}");
                };
                rows += found.rows.len();
                assert!(rows <= 4, "{column}: the pages do not end");
                let Some(marker) = next else { break };
                after = Some(marker);
            }
            assert_eq!(rows, 4, "{column} descending={descending}");
        }
    }

    let text = |value: &str| json!({ "text": value });
    let nan = json!({ "real": "NaN" });
    let huge = json!({ "uint": u64::MAX });
    let cases: [(&str, usize, Vec<Value>); 5] = [
        (
            "name",
            0,
            vec![json!({ "int": 1 }), json!({ "real": "1" }), huge.clone()],
        ),
        (
            "score",
            0,
            vec![json!({ "int": 1 }), nan.clone(), huge.clone()],
        ),
        ("n", 0, vec![nan.clone(), huge.clone()]),
        // The rowid is the second value, never NULL, and a whole number.
        (
            "name",
            1,
            vec![json!("null"), text("1"), json!({ "real": "1" })],
        ),
        (
            "id",
            0,
            vec![json!("null"), text("1"), json!({ "bytes": "YQ==" })],
        ),
    ];
    for (column, index, values) in cases {
        let (_, first) = page(&folder, &db, (column, false), 0, None);
        let first = first.unwrap_or_else(|| panic!("no first page of {column}"));
        let marker: Value = serde_json::from_str(&first).unwrap();
        for value in values {
            let mut forged = marker.clone();
            forged["values"][index] = value;
            let after = Some(forged.to_string());
            assert_refused_cursor(
                page(&folder, &db, (column, false), 0, after).0,
                &forged.to_string(),
            );
        }
    }
    // A table with a key is not paged by offset.
    assert_refused_cursor(page(&folder, &db, ("name", false), 2, None).0, "offset");
}
