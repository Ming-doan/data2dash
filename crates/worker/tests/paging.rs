//! The pages of the preview of SQLite: which columns can be sorted, and what a page reads.

mod support;

use std::path::Path;

use data2dash_protocol::worker::{Job, Reply, SqliteErrorKind};
use rusqlite::Connection;
use support::Folder;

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
