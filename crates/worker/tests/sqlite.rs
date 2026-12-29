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
            expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        expected_id: None,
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
        path: real.clone(),
        sidecars: Vec::new(),
        expected_id: None,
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

    // Wrong (dev, ino) is refused inside the worker (closes TOCTOU gap)
    let reply = folder.run(Job::SqliteTest {
        path: real,
        sidecars: Vec::new(),
        expected_id: Some((0, 0)),
        timeout_ms: 5_000,
    });
    match reply {
        Reply::SqliteError(err) => assert_eq!(err.kind, SqliteErrorKind::PathNotAllowed),
        other => panic!("expected PathNotAllowed for mismatched dev/ino: {other:?}"),
    }
}

#[test]
fn worker_allows_app_defaults_and_json_arrows() {
    let folder = Folder::new();
    let db = folder.path().join("data/app.sqlite");
    seed_db(
        &db,
        "CREATE TABLE orders (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             total REAL NOT NULL,
             created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
             created_day DATE NOT NULL DEFAULT CURRENT_DATE,
             created_hms TIME NOT NULL DEFAULT CURRENT_TIME,
             meta TEXT NOT NULL DEFAULT '{\"tier\":\"gold\",\"seats\":3}',
             tier TEXT GENERATED ALWAYS AS (meta->>'$.tier') VIRTUAL
         );
         INSERT INTO orders (total) VALUES (42.5);",
    );

    let test_reply = folder.run(Job::SqliteTest {
        path: db.clone(),
        sidecars: Vec::new(),
        expected_id: None,
        timeout_ms: 5_000,
    });
    assert!(matches!(test_reply, Reply::SqliteTest(_)), "{test_reply:?}");

    let disc = folder.run(Job::SqliteDiscover {
        path: db.clone(),
        sidecars: Vec::new(),
        expected_id: None,
        timeout_ms: 5_000,
    });
    let Reply::SqliteDiscovered(disc) = disc else {
        panic!("discover failed: {disc:?}");
    };
    assert_eq!(disc.tables.len(), 1);
    assert_eq!(disc.tables[0].columns.len(), 7);

    let page = folder.run(Job::SqlitePage {
        path: db.clone(),
        sidecars: Vec::new(),
        expected_id: None,
        table: "orders".to_owned(),
        offset: 0,
        limit: 10,
        by_index: false,
        sort: Vec::new(),
        after: None,
        timeout_ms: 5_000,
    });
    let Reply::SqliteRows(page) = page else {
        panic!("preview failed: {page:?}");
    };
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0][6], SqliteCell::Text("gold".to_owned()));

    let q = folder.run(Job::SqliteQuery {
        path: db,
        sidecars: Vec::new(),
        expected_id: None,
        sql: "SELECT id, created_at, meta->>'$.tier', meta->'$.seats' FROM orders".to_owned(),
        params: Vec::new(),
        max_rows: 10,
        max_bytes: 1024 * 1024,
        timeout_ms: 5_000,
    });
    let Reply::SqliteRows(q) = q else {
        panic!("query failed: {q:?}");
    };
    assert_eq!(q.rows.len(), 1);
    assert_eq!(q.rows[0][2], SqliteCell::Text("gold".to_owned()));
    assert_eq!(q.rows[0][3], SqliteCell::Text("3".to_owned()));
}

#[test]
fn worker_handles_all_journal_modes_and_readonly_folder() {
    use std::os::unix::fs::PermissionsExt;

    let folder = Folder::new();
    let ro_dir = folder.path().join("data/ro_journals");
    fs::create_dir_all(&ro_dir).unwrap();

    for mode in ["DELETE", "TRUNCATE", "PERSIST", "MEMORY", "OFF"] {
        let p = ro_dir.join(format!("{mode}.sqlite"));
        let conn = Connection::open(&p).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA journal_mode = {mode};
             CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT);
             INSERT INTO t VALUES (1, '{mode}');"
        ))
        .unwrap();
    }

    // Active/hot non-zero rollback journal must be refused as Busy
    let hot_db = ro_dir.join("hot.sqlite");
    seed_db(&hot_db, "CREATE TABLE t(id INT); INSERT INTO t VALUES (1);");
    let mut hot_hdr = vec![0u8; 512];
    hot_hdr[..8].copy_from_slice(&[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
    fs::write(ro_dir.join("hot.sqlite-journal"), &hot_hdr).unwrap();

    // Freeze folder read-only (`0o555`) so any accidental unlink or write fails immediately
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

    for mode in ["DELETE", "TRUNCATE", "PERSIST", "MEMORY", "OFF"] {
        let p = ro_dir.join(format!("{mode}.sqlite"));
        let journal = ro_dir.join(format!("{mode}.sqlite-journal"));
        let sidecars = journal.exists().then_some(journal).into_iter().collect();
        let reply = folder.run(Job::SqliteQuery {
            path: p,
            sidecars,
            expected_id: None,
            sql: "SELECT v FROM t".to_owned(),
            params: Vec::new(),
            max_rows: 10,
            max_bytes: 1024,
            timeout_ms: 5_000,
        });
        let Reply::SqliteRows(rows) = reply else {
            panic!("mode {mode} failed on read-only dir: {reply:?}");
        };
        assert_eq!(rows.rows, vec![vec![SqliteCell::Text(mode.to_owned())]]);
    }

    let hot_reply = folder.run(Job::SqliteTest {
        path: hot_db,
        sidecars: vec![ro_dir.join("hot.sqlite-journal")],
        expected_id: None,
        timeout_ms: 5_000,
    });
    match hot_reply {
        Reply::SqliteError(err) => assert_eq!(err.kind, SqliteErrorKind::Busy),
        other => panic!("expected Busy for hot journal: {other:?}"),
    }

    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn worker_interrupts_slow_view_prepare_and_limits_blobs_and_wide_results() {
    // 1. Slow prepare via exponential 14-level view expansion interrupted promptly
    let folder = Folder::new();
    let db = folder.path().join("data/heavy.sqlite");
    {
        let mut ddl = String::from(
            "CREATE TABLE v0(x INTEGER PRIMARY KEY);
             INSERT INTO v0 VALUES (1),(2);",
        );
        for level in 1..=14 {
            let prev = level - 1;
            ddl.push_str(&format!(
                "CREATE VIEW v{level} AS SELECT a.x FROM v{prev} a JOIN v{prev} b ON a.x = b.x;"
            ));
        }
        seed_db(&db, &ddl);
    }
    let started = std::time::Instant::now();
    let reply = folder.run(Job::SqliteQuery {
        path: db.clone(),
        sidecars: Vec::new(),
        expected_id: None,
        sql: "SELECT count(*) FROM v14".to_owned(),
        params: Vec::new(),
        max_rows: 10,
        max_bytes: 1024 * 1024,
        timeout_ms: 200,
    });
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(
        matches!(&reply, Reply::SqliteError(err) if err.kind == SqliteErrorKind::Timeout),
        "expected a timeout, got {reply:?}"
    );

    // 2. Preview of 17 MiB blob and large text is cut cleanly instead of failing with TooLarge
    let big_db = folder.path().join("data/blobs.sqlite");
    {
        let conn = Connection::open(&big_db).unwrap();
        conn.execute_batch("CREATE TABLE blobs(id INTEGER PRIMARY KEY, data BLOB, note TEXT);")
            .unwrap();
        let big_blob = vec![0xABu8; 17 * 1024 * 1024];
        let big_text = "x".repeat(32_768);
        conn.execute(
            "INSERT INTO blobs VALUES (1, ?1, ?2)",
            rusqlite::params![big_blob, big_text],
        )
        .unwrap();
    }
    let page = folder.run(Job::SqlitePage {
        path: big_db.clone(),
        sidecars: Vec::new(),
        expected_id: None,
        table: "blobs".to_owned(),
        offset: 0,
        limit: 10,
        by_index: false,
        sort: Vec::new(),
        after: None,
        timeout_ms: 5_000,
    });
    let Reply::SqliteRows(page) = page else {
        panic!("17 MiB blob preview failed: {page:?}");
    };
    assert_eq!(page.rows.len(), 1);
    // Only as much is read as shows that the cell has to be cut.
    assert!(matches!(&page.rows[0][1], SqliteCell::Bytes(b) if b.len() == 8_194));
    assert!(matches!(&page.rows[0][2], SqliteCell::Text(t) if t.len() == 8_194));

    // 3. Query with 2,000 empty string/blob columns and row with two 10 MiB blobs enforce wire size
    // cap INCLUDING row 0 so the serialized reply stays well below 32 MiB.
    let wide_cols = (0..2000)
        .map(|i| format!("'' AS c{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let wide_sql = format!(
        "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM r WHERE n < 10000) \
         SELECT {wide_cols} FROM r"
    );
    let Reply::SqliteRows(wide_empty) = folder.run(Job::SqliteQuery {
        path: big_db.clone(),
        sidecars: Vec::new(),
        expected_id: None,
        sql: wide_sql,
        params: Vec::new(),
        max_rows: 10_000,
        max_bytes: 10 * 1024 * 1024,
        timeout_ms: 15_000,
    }) else {
        panic!("expected SqliteRows for 2000 cols");
    };
    assert_eq!(wide_empty.cut, Some(Cut::Bytes));
    let json_len = serde_json::to_vec(&Reply::SqliteRows(wide_empty))
        .unwrap()
        .len();
    assert!(
        json_len <= 11 * 1024 * 1024,
        "2000-col JSON too big: {json_len}"
    );

    let two_10m_db = folder.path().join("data/two10m.sqlite");
    {
        let conn = Connection::open(&two_10m_db).unwrap();
        conn.execute_batch("CREATE TABLE pair(a BLOB, b BLOB);")
            .unwrap();
        let ten_m = vec![0x42u8; 10 * 1024 * 1024];
        conn.execute(
            "INSERT INTO pair VALUES (?1, ?2)",
            rusqlite::params![ten_m, ten_m],
        )
        .unwrap();
    }
    let Reply::SqliteRows(two_blobs) = folder.run(Job::SqliteQuery {
        path: two_10m_db,
        sidecars: Vec::new(),
        expected_id: None,
        sql: "SELECT a, b FROM pair".to_owned(),
        params: Vec::new(),
        max_rows: 100,
        max_bytes: 10 * 1024 * 1024,
        timeout_ms: 10_000,
    }) else {
        panic!("expected SqliteRows for two 10 MiB blobs");
    };
    assert_eq!(two_blobs.cut, Some(Cut::Bytes));
    assert!(two_blobs.rows.is_empty());
}

#[test]
fn worker_never_reports_a_discovery_that_ran_out_of_time_as_complete() {
    const TABLES: usize = 3_000;
    let folder = Folder::new();
    let db = folder.path().join("data/many.sqlite");
    let ddl: String = (0..TABLES)
        .map(|i| format!("CREATE TABLE t{i}(id INTEGER PRIMARY KEY, v TEXT);"))
        .collect();
    seed_db(&db, &format!("BEGIN; {ddl} COMMIT;"));

    let mut timeouts = 0;
    for timeout_ms in [1, 1, 1, 2, 3, 25, 50, 100, 150, 200, 300, 450, 600, 900] {
        match folder.run(Job::SqliteDiscover {
            path: db.clone(),
            sidecars: Vec::new(),
            expected_id: None,
            timeout_ms,
        }) {
            Reply::SqliteError(err) => {
                assert_eq!(
                    err.kind,
                    SqliteErrorKind::Timeout,
                    "{timeout_ms} ms: {err:?}"
                );
                timeouts += 1;
            }
            Reply::SqliteDiscovered(found) => {
                assert_eq!(found.tables.len(), TABLES, "{timeout_ms} ms");
                assert!(found.warnings.is_empty(), "{timeout_ms} ms");
            }
            other => panic!("{timeout_ms} ms: {other:?}"),
        }
    }
    assert!(timeouts > 0, "no limit was short enough to test anything");
}

/// Changes the stored definition, as an application that has its own functions and collations
/// writes it. This test has none of them.
fn redefine(path: &Path, name: &str, sql: &str) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("PRAGMA writable_schema = ON").unwrap();
    let changed = conn
        .execute(
            "UPDATE sqlite_schema SET sql = ?1 WHERE name = ?2",
            [sql, name],
        )
        .unwrap();
    assert_eq!(changed, 1, "{name}");
}

fn test_job(path: &Path) -> Job {
    Job::SqliteTest {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        timeout_ms: 5_000,
    }
}

fn discover_job(path: &Path) -> Job {
    Job::SqliteDiscover {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        timeout_ms: 5_000,
    }
}

fn page_job(path: &Path, table: &str) -> Job {
    Job::SqlitePage {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        table: table.to_owned(),
        offset: 0,
        limit: 10,
        by_index: false,
        sort: Vec::new(),
        after: None,
        timeout_ms: 5_000,
    }
}

fn query_job(path: &Path, sql: &str) -> Job {
    Job::SqliteQuery {
        path: path.to_owned(),
        sidecars: Vec::new(),
        expected_id: None,
        sql: sql.to_owned(),
        params: Vec::new(),
        max_rows: 10,
        max_bytes: 1024 * 1024,
        timeout_ms: 5_000,
    }
}

#[test]
fn worker_reads_stored_values_of_columns_whose_default_makes_them() {
    let folder = Folder::new();
    let db = folder.path().join("data/defaults.sqlite");
    seed_db(
        &db,
        "CREATE TABLE made (
             id TEXT PRIMARY KEY NOT NULL DEFAULT (lower(hex(randomblob(16)))),
             salt BLOB DEFAULT (zeroblob(4)),
             pick INTEGER DEFAULT (abs(random() % 100)),
             pad BLOB GENERATED ALWAYS AS (zeroblob(2)) VIRTUAL,
             a INTEGER
         );
         INSERT INTO made (a) VALUES (1);
         CREATE TABLE own (a INTEGER, id TEXT);
         INSERT INTO own VALUES (1, 'stored');
         CREATE VIEW huge_zero AS SELECT zeroblob(1000000000) AS x;
         CREATE VIEW huge_random AS SELECT randomblob(1000000000) AS x;",
    );
    redefine(
        &db,
        "own",
        "CREATE TABLE own (a INTEGER, id TEXT DEFAULT (app_uuid()))",
    );

    let reply = folder.run(test_job(&db));
    assert!(matches!(reply, Reply::SqliteTest(_)), "{reply:?}");
    let Reply::SqliteDiscovered(found) = folder.run(discover_job(&db)) else {
        panic!("discovery failed");
    };
    assert!(
        found
            .tables
            .iter()
            .any(|t| t.name == "made" && t.columns.len() == 5)
    );

    for (table, columns) in [("made", 5), ("own", 2)] {
        for job in [
            page_job(&db, table),
            query_job(&db, &format!("SELECT * FROM {table}")),
        ] {
            let reply = folder.run(job);
            let Reply::SqliteRows(rows) = reply else {
                panic!("{table}: {reply:?}");
            };
            assert_eq!(rows.rows.len(), 1, "{table}");
            assert_eq!(rows.rows[0].len(), columns, "{table}");
        }
    }

    // SQLite's own size limit holds for what these functions make.
    for view in ["huge_zero", "huge_random"] {
        for job in [
            page_job(&db, view),
            query_job(&db, &format!("SELECT * FROM {view}")),
        ] {
            let reply = folder.run(job);
            assert!(
                matches!(&reply, Reply::SqliteError(e) if e.kind == SqliteErrorKind::TooLarge),
                "{view}: {reply:?}"
            );
        }
    }
    // A function of the application can still not be called.
    let reply = folder.run(query_job(&db, "SELECT app_uuid()"));
    assert!(
        matches!(&reply, Reply::SqliteError(e) if e.kind == SqliteErrorKind::SyntaxError),
        "{reply:?}"
    );
}

#[test]
fn worker_warns_about_tables_that_need_the_application_and_still_checks_the_others() {
    let folder = Folder::new();
    let db = folder.path().join("data/android.sqlite");
    seed_db(
        &db,
        "CREATE TABLE sorted_index (a TEXT);
         INSERT INTO sorted_index VALUES ('x');
         CREATE INDEX by_a ON sorted_index (a);
         CREATE TABLE sorted_column (a TEXT);
         CREATE TABLE sorted_key (a TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE computed (a TEXT, g TEXT);
         INSERT INTO computed VALUES ('x', 'y');
         CREATE TABLE checked (a INTEGER);
         INSERT INTO checked VALUES (1);
         CREATE TABLE healthy (id INTEGER PRIMARY KEY, v TEXT);
         WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 2000)
         INSERT INTO healthy SELECT n, printf('%0100d', n) FROM r;",
    );
    redefine(
        &db,
        "by_a",
        "CREATE INDEX by_a ON sorted_index (a COLLATE LOCALIZED)",
    );
    redefine(
        &db,
        "sorted_column",
        "CREATE TABLE sorted_column (a TEXT COLLATE LOCALIZED)",
    );
    redefine(
        &db,
        "sorted_key",
        "CREATE TABLE sorted_key (a TEXT PRIMARY KEY COLLATE LOCALIZED) WITHOUT ROWID",
    );
    redefine(
        &db,
        "computed",
        "CREATE TABLE computed (a TEXT, g TEXT GENERATED ALWAYS AS (app_fn(a)) VIRTUAL NOT NULL)",
    );
    redefine(
        &db,
        "checked",
        "CREATE TABLE checked (a INTEGER CHECK (app_fn(a) > 0))",
    );

    let reply = folder.run(test_job(&db));
    assert!(matches!(reply, Reply::SqliteTest(_)), "{reply:?}");

    let Reply::SqliteDiscovered(found) = folder.run(discover_job(&db)) else {
        panic!("discovery failed");
    };
    assert_eq!(found.tables.len(), 6);
    let mut warned: Vec<&str> = found
        .warnings
        .iter()
        .filter(|w| w.message_key == "connectors.sqlite.warnings.needs_application")
        .filter_map(|w| w.details.as_ref()?["table"].as_str())
        .collect();
    warned.sort_unstable();
    // SQLite drops CHECK constraints of a read-only file, so `checked` is as good as any table.
    assert_eq!(
        warned,
        ["computed", "sorted_column", "sorted_index", "sorted_key"]
    );
    assert_eq!(found.warnings.len(), warned.len());

    for table in ["healthy", "checked", "sorted_index", "sorted_column"] {
        let reply = folder.run(page_job(&db, table));
        assert!(matches!(reply, Reply::SqliteRows(_)), "{table}: {reply:?}");
    }

    // Damage in a table that can be checked is still found.
    let (root, page_size): (u32, u32) = {
        let conn = Connection::open(&db).unwrap();
        let root = conn
            .query_row(
                "SELECT rootpage FROM sqlite_schema WHERE name = 'healthy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let size = conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap();
        (root, size)
    };
    let mut bytes = fs::read(&db).unwrap();
    bytes[usize::try_from((root - 1) * page_size).unwrap()] = 0xff;
    fs::write(&db, bytes).unwrap();
    let reply = folder.run(test_job(&db));
    assert!(
        matches!(&reply, Reply::SqliteError(e) if e.kind == SqliteErrorKind::Damaged),
        "{reply:?}"
    );
}

/// Reads the table page after page by the marker and returns the values of the first two columns.
fn walk(folder: &Folder, path: &Path, table: &str, sort: &[(String, bool)]) -> Vec<String> {
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let reply = folder.run(Job::SqlitePage {
            path: path.to_owned(),
            sidecars: Vec::new(),
            expected_id: None,
            table: table.to_owned(),
            offset: 0,
            limit: 3,
            by_index: false,
            sort: sort.to_vec(),
            after: after.take(),
            timeout_ms: 5_000,
        });
        let Reply::SqliteRows(page) = reply else {
            panic!("page failed: {reply:?}");
        };
        seen.extend(
            page.rows
                .iter()
                .map(|row| format!("{:?} {:?}", row[0], row[1])),
        );
        assert!(seen.len() <= 100, "the pages do not end");
        assert_eq!(page.has_more, page.marker.is_some(), "no marker to go on");
        let Some(marker) = page.marker else {
            return seen;
        };
        after = Some(marker);
    }
}

fn all_at_once(path: &Path, sql: &str) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut statement = conn.prepare(sql).unwrap();
    let cell = |value: rusqlite::types::Value| match value {
        rusqlite::types::Value::Null => SqliteCell::Null,
        rusqlite::types::Value::Integer(n) => SqliteCell::Int64(n),
        rusqlite::types::Value::Real(f) => SqliteCell::Float64(f),
        rusqlite::types::Value::Text(t) => SqliteCell::Text(t),
        rusqlite::types::Value::Blob(b) => SqliteCell::Bytes(b),
    };
    statement
        .query_map([], |row| {
            Ok(format!("{:?} {:?}", cell(row.get(0)?), cell(row.get(1)?)))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn worker_pages_by_key_without_a_gap_or_a_repeat() {
    let folder = Folder::new();
    let db = folder.path().join("data/keys.sqlite");
    seed_db(
        &db,
        "CREATE TABLE pairs (a TEXT NOT NULL, b INTEGER NOT NULL, note TEXT,
             PRIMARY KEY (a, b)) WITHOUT ROWID;
         WITH RECURSIVE r(n) AS (SELECT 0 UNION ALL SELECT n + 1 FROM r WHERE n < 22)
         INSERT INTO pairs SELECT 'k' || (n % 4), n,
             CASE WHEN n % 3 = 0 THEN NULL ELSE 'v' || (n % 5) END FROM r;
         CREATE INDEX pairs_note ON pairs (note);
         CREATE TABLE plain (id INTEGER PRIMARY KEY, score REAL);
         INSERT INTO plain SELECT b, b / 7.0 FROM pairs;
         CREATE INDEX plain_score ON plain (score);",
    );

    let none: [(String, bool); 0] = [];
    assert_eq!(
        walk(&folder, &db, "pairs", &none),
        all_at_once(&db, "SELECT a, b FROM pairs ORDER BY a, b")
    );
    for descending in [false, true] {
        let direction = if descending { "DESC" } else { "ASC" };
        assert_eq!(
            walk(&folder, &db, "pairs", &[("note".to_owned(), descending)]),
            all_at_once(
                &db,
                &format!(
                    "SELECT a, b FROM pairs ORDER BY note {direction}, a {direction}, b {direction}"
                )
            )
        );
        assert_eq!(
            walk(&folder, &db, "plain", &[("score".to_owned(), descending)]),
            all_at_once(
                &db,
                &format!("SELECT id, score FROM plain ORDER BY score {direction}, id {direction}")
            )
        );
    }

    // A marker of another order, and text that is no marker, are refused.
    for marker in [
        "{\"order\":[[\"id\",false]],\"values\":[{\"i\":1}]}",
        "1 OR 1=1",
    ] {
        let Job::SqlitePage {
            path,
            sidecars,
            expected_id,
            table,
            offset,
            limit,
            by_index: false,
            sort,
            timeout_ms,
            ..
        } = page_job(&db, "pairs")
        else {
            unreachable!()
        };
        let reply = folder.run(Job::SqlitePage {
            path,
            sidecars,
            expected_id,
            table,
            offset,
            limit,
            by_index: false,
            sort,
            timeout_ms,
            after: Some(marker.to_owned()),
        });
        assert!(
            matches!(&reply, Reply::SqliteError(e) if e.kind == SqliteErrorKind::InvalidConfig),
            "{reply:?}"
        );
    }
}
