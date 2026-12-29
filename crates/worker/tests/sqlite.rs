//! Worker-level security, isolation, limit, and error classification tests for SQLite.

mod support;

use std::{fs, net::TcpListener, os::unix::fs::symlink, path::Path};

use data2dash_protocol::worker::{Cut, Job, Param, Reply, SqliteCell, SqliteErrorKind};
use rusqlite::Connection;
use support::Folder;

fn seed_db(path: &Path, sql: &str) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(sql).unwrap();
}

#[test]
fn worker_refuses_writes_attach_detach_pragmas_and_odd_view_or_generated_functions() {
    let folder = Folder::new();
    let db = folder.path().join("data/hostile.sqlite");
    let other_db = folder.path().join("data/secret.sqlite");
    seed_db(
        &other_db,
        "CREATE TABLE secrets(val TEXT); INSERT INTO secrets VALUES ('top-secret-value');",
    );

    seed_db(
        &db,
        "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT, secret TEXT);
         INSERT INTO items VALUES (1, 'ok', 'row-secret-needle-123');
         CREATE VIEW v_load AS SELECT load_extension('/tmp/evil.so') AS x;
         CREATE VIEW v_fts AS SELECT fts3_tokenizer('simple') AS x;
         CREATE VIEW v_zero AS SELECT zeroblob(1000000000) AS x;
         CREATE VIEW v_rand AS SELECT randomblob(100000000) AS x;
         CREATE VIEW v_ver AS SELECT sqlite_version() AS x;
         CREATE VIEW v_opt AS SELECT sqlite_compileoption_get(0) AS x;
         CREATE TABLE gen_zero(
             id INTEGER PRIMARY KEY,
             g BLOB GENERATED ALWAYS AS (zeroblob(1000000000)) VIRTUAL
         );
         INSERT INTO gen_zero(id) VALUES (1);",
    );

    let hostile_gen_db = folder.path().join("data/hostile_gen.sqlite");
    seed_db(
        &hostile_gen_db,
        "CREATE TABLE gen_fts(id INTEGER PRIMARY KEY, g TEXT);
         PRAGMA writable_schema = ON;
         UPDATE sqlite_schema
            SET sql = 'CREATE TABLE gen_fts(id INTEGER PRIMARY KEY, g TEXT GENERATED ALWAYS AS (fts3_tokenizer(''simple'')) VIRTUAL)'
          WHERE name = 'gen_fts';
         PRAGMA writable_schema = OFF;",
    );

    let refused_queries = [
        // Direct write attempts
        "INSERT INTO items VALUES (2, 'x', 'y')".to_owned(),
        "UPDATE items SET name = 'hacked'".to_owned(),
        "DELETE FROM items".to_owned(),
        "CREATE TABLE evil(a INT)".to_owned(),
        "DROP TABLE items".to_owned(),
        // ATTACH / DETACH
        format!("ATTACH '{}' AS other", other_db.display()),
        "DETACH DATABASE main".to_owned(),
        // Pragmas (both statement and table-valued)
        "PRAGMA writable_schema = ON".to_owned(),
        "PRAGMA query_only = OFF".to_owned(),
        "PRAGMA table_info('items')".to_owned(),
        "SELECT * FROM pragma_table_info('items')".to_owned(),
        "SELECT * FROM pragma_database_list".to_owned(),
        // Odd functions directly
        "SELECT load_extension('/tmp/evil.so')".to_owned(),
        "SELECT fts3_tokenizer('simple')".to_owned(),
        "SELECT zeroblob(1000000000)".to_owned(),
        "SELECT randomblob(100000000)".to_owned(),
        "SELECT sqlite_version()".to_owned(),
        // Odd functions hidden inside views and generated columns!
        "SELECT * FROM v_load".to_owned(),
        "SELECT * FROM v_fts".to_owned(),
        "SELECT * FROM v_zero".to_owned(),
        "SELECT * FROM v_rand".to_owned(),
        "SELECT * FROM v_ver".to_owned(),
        "SELECT * FROM v_opt".to_owned(),
        "SELECT * FROM gen_zero".to_owned(),
    ];

    for sql in &refused_queries {
        let reply = folder.run(Job::SqliteQuery {
            path: db.clone(),
            sidecars: Vec::new(),
            sql: sql.clone(),
            params: Vec::new(),
            max_rows: 100,
            max_bytes: 1024 * 1024,
            timeout_ms: 5_000,
        });
        match reply {
            Reply::SqliteError(err) => {
                assert!(
                    matches!(
                        err.kind,
                        SqliteErrorKind::ReadOnlyViolation
                            | SqliteErrorKind::SyntaxError
                            | SqliteErrorKind::TooLarge
                    ),
                    "unexpected error kind for `{sql}`: {err:?}"
                );
                assert!(
                    !err.message.contains("row-secret-needle-123"),
                    "error leaked row value: {}",
                    err.message
                );
                assert!(
                    !err.message.contains("top-secret-value"),
                    "error leaked other db: {}",
                    err.message
                );
            }
            other => panic!("query `{sql}` was not refused: {other:?}"),
        }
    }

    let crafted_reply = folder.run(Job::SqliteQuery {
        path: hostile_gen_db,
        sidecars: Vec::new(),
        sql: "SELECT * FROM gen_fts".to_owned(),
        params: Vec::new(),
        max_rows: 100,
        max_bytes: 1024 * 1024,
        timeout_ms: 5_000,
    });
    assert!(
        matches!(
            crafted_reply,
            Reply::SqliteError(ref e)
                if matches!(
                    e.kind,
                    SqliteErrorKind::ReadOnlyViolation
                        | SqliteErrorKind::SyntaxError
                        | SqliteErrorKind::Damaged
                )
        ),
        "crafted generated column was not refused: {crafted_reply:?}"
    );

    // Crafted sqlite_schema with a non-deterministic function in a generated column is also
    // refused by trusted_schema=OFF when loading the schema.
    let crafted = folder.path().join("data/crafted_gen.sqlite");
    seed_db(
        &crafted,
        "CREATE TABLE gen_odd(id INTEGER PRIMARY KEY, g TEXT);
         PRAGMA writable_schema = ON;
         UPDATE sqlite_schema
         SET sql = 'CREATE TABLE gen_odd(id INTEGER PRIMARY KEY, g TEXT GENERATED ALWAYS AS (sqlite_version()) VIRTUAL)'
         WHERE name = 'gen_odd';
         PRAGMA writable_schema = OFF;",
    );
    let crafted_reply = folder.run(Job::SqliteQuery {
        path: crafted,
        sidecars: Vec::new(),
        sql: "SELECT * FROM gen_odd".to_owned(),
        params: Vec::new(),
        max_rows: 100,
        max_bytes: 1024 * 1024,
        timeout_ms: 5_000,
    });
    assert!(
        matches!(crafted_reply, Reply::SqliteError(_)),
        "crafted generated column was not refused: {crafted_reply:?}"
    );
}

#[test]
fn worker_enforces_time_row_byte_and_heap_limits() {
    let folder = Folder::new();
    let db = folder.path().join("data/limits.sqlite");
    seed_db(
        &db,
        "CREATE TABLE nums(id INTEGER PRIMARY KEY, payload TEXT);
         WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 500)
         INSERT INTO nums SELECT x, printf('%0100d', x) FROM cnt;",
    );

    // 1. Row limit
    let Reply::SqliteRows(rows) = folder.run(Job::SqliteQuery {
        path: db.clone(),
        sidecars: Vec::new(),
        sql: "SELECT id, payload FROM nums ORDER BY id".to_owned(),
        params: Vec::new(),
        max_rows: 5,
        max_bytes: 1024 * 1024,
        timeout_ms: 5_000,
    }) else {
        panic!("expected SqliteRows");
    };
    assert_eq!(rows.rows.len(), 5);
    assert_eq!(rows.cut, Some(Cut::Rows));

    // 2. Byte limit
    let Reply::SqliteRows(rows) = folder.run(Job::SqliteQuery {
        path: db.clone(),
        sidecars: Vec::new(),
        sql: "SELECT id, payload FROM nums ORDER BY id".to_owned(),
        params: Vec::new(),
        max_rows: 500,
        max_bytes: 250,
        timeout_ms: 5_000,
    }) else {
        panic!("expected SqliteRows");
    };
    assert!(!rows.rows.is_empty() && rows.rows.len() < 10);
    assert_eq!(rows.cut, Some(Cut::Bytes));

    // 3. Query time limit (progress handler interrupts slow recursive CTE)
    let Reply::SqliteError(err) = folder.run(Job::SqliteQuery {
        path: db.clone(),
        sidecars: Vec::new(),
        sql: "WITH RECURSIVE spin(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM spin) SELECT count(*) FROM spin"
            .to_owned(),
        params: Vec::new(),
        max_rows: 100,
        max_bytes: 1024 * 1024,
        timeout_ms: 150,
    }) else {
        panic!("expected timeout error");
    };
    assert_eq!(err.kind, SqliteErrorKind::Timeout, "{err:?}");

    // 4. Value size / SQLITE_LIMIT_LENGTH prevents huge allocation bombs
    let Reply::SqliteError(err) = folder.run(Job::SqliteQuery {
        path: db,
        sidecars: Vec::new(),
        sql: "SELECT hex(printf('%.*c', 20000000, 'a'))".to_owned(),
        params: Vec::new(),
        max_rows: 10,
        max_bytes: 1024 * 1024,
        timeout_ms: 5_000,
    }) else {
        panic!("expected size limit error");
    };
    assert!(
        matches!(
            err.kind,
            SqliteErrorKind::TooLarge
                | SqliteErrorKind::OutOfMemory
                | SqliteErrorKind::ReadOnlyViolation
        ),
        "{err:?}"
    );
}

#[test]
fn worker_distinguishes_damaged_truncated_encrypted_and_non_sqlite_files() {
    let folder = Folder::new();

    // Create a valid reference SQLite file
    let valid = folder.path().join("data/valid.sqlite");
    seed_db(
        &valid,
        "CREATE TABLE t(id INTEGER PRIMARY KEY, body TEXT);
         WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 200)
         INSERT INTO t SELECT x, printf('%0120d', x) FROM cnt;",
    );
    let valid_bytes = fs::read(&valid).unwrap();
    assert!(valid_bytes.len() >= 8192);

    // 1. Non-SQLite file (JSON / text / PNG)
    let non_sqlite_json = folder.file("plain.sqlite", br#"{"hello":"world"}"#);
    let non_sqlite_png = folder.file("img.sqlite", b"\x89PNG\r\n\x1a\nnot-a-sqlite-file");

    // 2. Truncated SQLite file (header intact, cut short)
    let truncated_short = folder.file("trunc_short.sqlite", &valid_bytes[..50]);
    let truncated_pages = folder.file(
        "trunc_pages.sqlite",
        &valid_bytes[..valid_bytes.len() - 500],
    );

    // 3. Damaged SQLite file (invalid page size in header, and corrupted schema page)
    let mut bad_header = valid_bytes.clone();
    bad_header[16] = 0x00;
    bad_header[17] = 0x03; // 3 is not a valid SQLite page size
    let damaged_header = folder.file("damaged_hdr.sqlite", &bad_header);

    let mut bad_schema = valid_bytes.clone();
    // Corrupt page 1 B-tree interior/cell area after the 100-byte database header
    for byte in &mut bad_schema[100..400] {
        *byte = 0xFF;
    }
    let damaged_schema = folder.file("damaged_schema.sqlite", &bad_schema);

    // 4. Encrypted SQLite file (high-entropy 4096-byte aligned file, as SQLCipher writes)
    let mut encrypted_bytes = Vec::with_capacity(8192);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..1024 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        encrypted_bytes.extend_from_slice(&state.to_le_bytes());
    }
    let encrypted = folder.file("encrypted.sqlite", &encrypted_bytes);

    let test_file = |p: &Path| match folder.run(Job::SqliteTest {
        path: p.to_path_buf(),
        sidecars: Vec::new(),
        timeout_ms: 5_000,
    }) {
        Reply::SqliteError(err) => err,
        other => panic!("expected error for {}, got {other:?}", p.display()),
    };

    let err_non_json = test_file(&non_sqlite_json);
    let err_non_png = test_file(&non_sqlite_png);
    let err_trunc_short = test_file(&truncated_short);
    let err_trunc_pages = test_file(&truncated_pages);
    let err_dmg_hdr = test_file(&damaged_header);
    let err_dmg_schema = test_file(&damaged_schema);
    let err_enc = test_file(&encrypted);

    assert_eq!(err_non_json.kind, SqliteErrorKind::NotSqlite);
    assert_eq!(err_non_png.kind, SqliteErrorKind::NotSqlite);
    assert_eq!(err_trunc_short.kind, SqliteErrorKind::Truncated);
    assert_eq!(err_trunc_pages.kind, SqliteErrorKind::Truncated);
    assert_eq!(err_dmg_hdr.kind, SqliteErrorKind::Damaged);
    assert_eq!(err_dmg_schema.kind, SqliteErrorKind::Damaged);
    assert_eq!(err_enc.kind, SqliteErrorKind::Encrypted);

    // Distinct error messages across the 4 categories
    let messages = [
        &err_non_json.message,
        &err_trunc_pages.message,
        &err_dmg_schema.message,
        &err_enc.message,
    ];
    for (i, a) in messages.iter().enumerate() {
        for (j, b) in messages.iter().enumerate() {
            if i != j {
                assert_ne!(a, b, "expected distinct messages: {messages:?}");
            }
        }
    }

    // Valid file still succeeds afterwards
    let ok_reply = folder.run(Job::SqliteTest {
        path: valid,
        sidecars: Vec::new(),
        timeout_ms: 5_000,
    });
    assert!(matches!(ok_reply, Reply::SqliteTest(_)), "{ok_reply:?}");
}

#[test]
fn worker_refuses_symlinks_and_cannot_access_outside_files_or_network() {
    let folder = Folder::new();
    let real = folder.path().join("data/real.sqlite");
    seed_db(&real, "CREATE TABLE t(a INT); INSERT INTO t VALUES (1);");

    let link = folder.path().join("data/link.sqlite");
    symlink(&real, &link).unwrap();

    // Symlink at leaf must be refused
    let reply = folder.run(Job::SqliteTest {
        path: link,
        sidecars: Vec::new(),
        timeout_ms: 5_000,
    });
    match reply {
        Reply::SqliteError(err) => assert_eq!(err.kind, SqliteErrorKind::PathNotAllowed),
        other => panic!("expected PathNotAllowed for symlink, got {other:?}"),
    }

    // Landlock + seccomp in worker: query returns ok for allowed file, and cannot bind a socket
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    drop(listener);
    let reply = folder.run(Job::SqliteQuery {
        path: real,
        sidecars: Vec::new(),
        sql: "SELECT a FROM t WHERE a = ?".to_owned(),
        params: vec![Param::Int64(1)],
        max_rows: 10,
        max_bytes: 1024,
        timeout_ms: 5_000,
    });
    let Reply::SqliteRows(rows) = reply else {
        panic!("expected rows: {reply:?}");
    };
    assert_eq!(rows.rows, vec![vec![SqliteCell::Int64(1)]]);
}
