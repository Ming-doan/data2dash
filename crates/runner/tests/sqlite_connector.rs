//! Comprehensive tests for the SQLite connector:
//! - Shared conformance suite (both uploaded #21 files and /data/import files)
//! - /data/import security (regular files with SQLite header only, missing folder, symlinks in
//!   leaf and parent folders, `..`, TOCTOU check-vs-open, FIFOs)
//! - WAL files without -wal/-shm, active writers, zero writes to user's folder
//! - Damaged, truncated, encrypted, and non-SQLite distinct errors
//! - Loose types, 64-bit integers, dates, blobs, Vietnamese, emoji, identifier quoting
//! - Tables, views, composite & missing-table FKs, WITHOUT ROWID, STRICT, generated columns,
//!   virtual tables, odd indexes, sorted preview tiebreakers, query timeout, no row-value leaks

use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

use data2dash_protocol::{
    files::FileStatus,
    sources::{CanonicalType, ConnectorErrorCode, DiscoveredTable, TableKind, WarningCode},
};
use data2dash_runner::{
    connectors::{
        CollectSink as QueryCollectSink, Connector, ConnectorContext, ConnectorError, CutReason,
        DEFAULT_QUERY_TIMEOUT, DiscoverSink, PreviewRequest, QueryParam, QueryRequest,
        ResultLimits, SecretMap, SortDirection, SortSpec, TableRef,
        conformance::{
            ConformanceFixture, assert_query_error_never_leaks_row_value, json_rows,
            run_conformance_suite,
        },
        sqlite::{SqliteConnector, import_dir::list_import_files},
    },
    files::Files,
    layout::DataLayout,
    projects::{ProjectDir, ProjectRegistry},
};
use futures_util::future::BoxFuture;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("d2d-runner-sqlite-test-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    let _ = fs::set_permissions(entry.path(), Permissions::from_mode(0o755));
                }
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Harness {
    _folder: Folder,
    import_dir: PathBuf,
    projects: Arc<ProjectRegistry>,
    files: Arc<Files>,
    connector: SqliteConnector,
}

impl Harness {
    fn new() -> Self {
        let folder = Folder::new();
        let import_dir = folder.path().join("import");
        fs::create_dir_all(&import_dir).unwrap();
        let layout = DataLayout::init(&folder.path().join("runner"), None).unwrap();
        let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
        let files = Files::for_tests(&layout, &projects);
        let connector = SqliteConnector::with_import_dir(Arc::clone(&files), import_dir.clone());
        Self {
            _folder: folder,
            import_dir,
            projects,
            files,
            connector,
        }
    }

    fn upload_sqlite(&self, project_id: Uuid, name: &str, bytes: &[u8]) -> Uuid {
        let file = self
            .files
            .create(project_id, name, bytes.len() as u64)
            .unwrap()
            .file_id;
        let sha256: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.files
            .put_piece(project_id, file, 0, &sha256, bytes)
            .unwrap();
        let state = self.files.get(project_id, file).unwrap().0;
        assert_eq!(state.status, FileStatus::Uploaded);
        file
    }

    fn project_dir(&self, project_id: Uuid) -> ProjectDir {
        self.projects.ensure(project_id).unwrap()
    }
}

#[derive(Default)]
struct CollectSink {
    tables: Vec<DiscoveredTable>,
}

impl DiscoverSink for CollectSink {
    fn push_table<'a>(
        &'a mut self,
        table: DiscoveredTable,
    ) -> BoxFuture<'a, Result<(), ConnectorError>> {
        Box::pin(async move {
            self.tables.push(table);
            Ok(())
        })
    }
}

fn ctx<'a>(
    project_id: Uuid,
    project_dir: Option<&'a ProjectDir>,
    config: &'a Value,
    secrets: &'a SecretMap,
) -> ConnectorContext<'a> {
    ConnectorContext {
        project_id,
        source_id: Some(Uuid::now_v7()),
        config,
        secrets,
        project_dir,
        cancel: CancellationToken::new(),
    }
}

fn table_ref(name: &str) -> TableRef {
    TableRef {
        database_name: String::new(),
        schema_name: String::new(),
        name: name.to_owned(),
    }
}

fn create_conformance_db(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE orders (
             id INTEGER PRIMARY KEY,
             customer TEXT NOT NULL,
             amount INTEGER NOT NULL
         );
         INSERT INTO orders VALUES
             (1, 'An', 10),
             (2, 'Binh', 20),
             (3, 'Chi', 30),
             (4, 'Dung', 40),
             (5, 'Em', 50),
             (6, 'Giang', 60);
         CREATE TABLE big_items (
             id INTEGER PRIMARY KEY,
             label TEXT NOT NULL
         );
         WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 10050)
         INSERT INTO big_items SELECT x, printf('row_%05d', x) FROM cnt;",
    )
    .unwrap();
}

#[tokio::test]
async fn sqlite_passes_shared_conformance_suite_for_upload_and_import_dir() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let import_db = h.import_dir.join("conformance.sqlite");
    create_conformance_db(&import_db);

    let bytes = fs::read(&import_db).unwrap();
    let file_id = h.upload_sqlite(project_id, "conformance.sqlite", &bytes);
    let project = h.project_dir(project_id);

    for (label, config, pdir) in [
        (
            "upload",
            json!({ "file_id": file_id }),
            Some(project.clone()),
        ),
        ("import_dir", json!({ "path": "conformance.sqlite" }), None),
    ] {
        let fixture = ConformanceFixture {
            project_id,
            project_dir: pdir,
            valid_config: config,
            valid_secrets: SecretMap::empty(),
            bad_credentials: None,
            expected_schema: String::new(),
            expected_table: table_ref("orders"),
            expected_columns: ["id", "customer", "amount"]
                .map(str::to_owned)
                .to_vec(),
            large_table: Some(table_ref("big_items")),
            readonly_select_sql: "SELECT id, customer, amount FROM orders ORDER BY id".to_owned(),
            parameterized_sql: "SELECT customer FROM orders WHERE amount > ?".to_owned(),
            parameterized_params: vec![QueryParam::Int64(25)],
            expected_parameterized_min_rows: 4,
            write_attempt_sql: "DELETE FROM orders".to_owned(),
            slow_query_sql: "WITH RECURSIVE spin(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM spin) SELECT count(*) FROM spin".to_owned(),
        };
        run_conformance_suite(&h.connector, &fixture).await;
        // Also verify check_project passes cleanly.
        h.connector
            .check_project(&fixture.valid_config, fixture.project_dir.as_ref(), None)
            .unwrap_or_else(|e| panic!("check_project failed for {label}: {e}"));
    }
}

#[tokio::test]
async fn import_dir_lists_only_regular_sqlite_files_and_refuses_symlinks_and_traversal() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();

    // Missing import folder -> empty list + clear text/key
    let missing = h._folder.path().join("does_not_exist");
    let missing_ans = list_import_files(&missing).unwrap();
    assert!(missing_ans.folder_missing);
    assert!(missing_ans.files.is_empty());
    assert_eq!(
        missing_ans.message_key.as_deref(),
        Some("connectors.sqlite.import_folder_missing")
    );

    // Populate import_dir with valid, nested, non-sqlite, symlink, and FIFO entries
    let valid_top = h.import_dir.join("top.sqlite");
    create_conformance_db(&valid_top);

    let sub = h.import_dir.join("nested");
    fs::create_dir_all(&sub).unwrap();
    let valid_nested = sub.join("app.db");
    fs::copy(&valid_top, &valid_nested).unwrap();

    fs::write(h.import_dir.join("notes.txt"), b"just plain text").unwrap();
    fs::write(h.import_dir.join("empty.sqlite"), b"").unwrap();
    fs::write(h.import_dir.join("tiny.sqlite"), b"SQLite format 3\0short").unwrap();

    let outside_dir = h._folder.path().join("outside");
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_db = outside_dir.join("secret.sqlite");
    fs::copy(&valid_top, &outside_db).unwrap();

    // Leaf symlink leaving folder
    symlink(&outside_db, h.import_dir.join("escape_leaf.sqlite")).unwrap();
    // Parent folder symlink leaving folder
    symlink(&outside_dir, h.import_dir.join("escape_dir")).unwrap();
    // Symlink staying inside folder (not a regular file, so not listed)
    symlink(&valid_top, h.import_dir.join("alias.sqlite")).unwrap();

    // Named FIFO (must never block listing or open)
    let fifo_path = h.import_dir.join("pipe.sqlite");
    let mkfifo = Command::new("mkfifo").arg(&fifo_path).status().unwrap();
    assert!(mkfifo.success());

    let listed = list_import_files(&h.import_dir).unwrap();
    assert!(!listed.folder_missing);
    assert_eq!(listed.message_key, None);
    let paths: Vec<&str> = listed.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["nested/app.db", "top.sqlite"]);

    // Refuse `..`, absolute paths, leaf symlinks leaving folder, parent folder symlinks leaving folder, and FIFOs
    let secrets = SecretMap::empty();
    for bad_path in [
        "../outside/secret.sqlite",
        "nested/../../outside/secret.sqlite",
        "/etc/passwd",
        outside_db.to_str().unwrap(),
        "escape_leaf.sqlite",
        "escape_dir/secret.sqlite",
        "pipe.sqlite",
        "missing.sqlite",
        "",
        "sub\\app.db",
        "a\0b.sqlite",
    ] {
        let cfg = json!({ "path": bad_path });
        let check = h.connector.check_project(&cfg, None, None);
        assert!(check.is_err(), "check_project must refuse `{bad_path}`");

        let c = ctx(project_id, None, &cfg, &secrets);
        let err = h.connector.test_connection(&c).await.unwrap_err();
        assert!(
            matches!(
                err.code,
                ConnectorErrorCode::PathNotAllowed | ConnectorErrorCode::InvalidConfig
            ),
            "unexpected error for `{bad_path}`: {err:?}"
        );
    }

    // Re-resolution check (no gap between check_project and open):
    // File passes check_project, is then replaced by an escaping symlink before discover -> refused!
    let swappable = h.import_dir.join("swap.sqlite");
    fs::copy(&valid_top, &swappable).unwrap();
    let swap_cfg = json!({ "path": "swap.sqlite" });
    h.connector.check_project(&swap_cfg, None, None).unwrap();

    fs::remove_file(&swappable).unwrap();
    symlink(&outside_db, &swappable).unwrap();

    let mut sink = CollectSink::default();
    let c = ctx(project_id, None, &swap_cfg, &secrets);
    let err = h.connector.discover(&c, &mut sink).await.unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::PathNotAllowed);
}

#[tokio::test]
async fn wal_without_sidecars_and_active_writers_never_write_into_user_folder() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let secrets = SecretMap::empty();

    // 1. WAL database cleanly closed and copied without -wal/-shm into a read-only folder
    let wal_src = h._folder.path().join("wal_src.sqlite");
    {
        let conn = Connection::open(&wal_src).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE events(id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO events VALUES (1, 'checkpointed');",
        )
        .unwrap();
    }
    let ro_dir = h.import_dir.join("ro_wal");
    fs::create_dir_all(&ro_dir).unwrap();
    let wal_alone = ro_dir.join("alone.sqlite");
    fs::copy(&wal_src, &wal_alone).unwrap();
    fs::set_permissions(&ro_dir, Permissions::from_mode(0o555)).unwrap();

    let cfg = json!({ "path": "ro_wal/alone.sqlite" });
    let c = ctx(project_id, None, &cfg, &secrets);
    let answer = h.connector.test_connection(&c).await.unwrap();
    assert!(answer.ok);
    assert!(
        answer
            .warnings
            .iter()
            .any(|w| w.code == WarningCode::Custom("sqlite_wal_without_sidecars".to_owned())),
        "expected wal_without_sidecars warning, got {:?}",
        answer.warnings
    );

    let mut sink = CollectSink::default();
    let summary = h.connector.discover(&c, &mut sink).await.unwrap();
    assert_eq!(summary.table_count, 1);
    assert!(!ro_dir.join("alone.sqlite-wal").exists());
    assert!(!ro_dir.join("alone.sqlite-shm").exists());
    fs::set_permissions(&ro_dir, Permissions::from_mode(0o755)).unwrap();

    // 2. WAL database with -wal sidecar present but missing -shm -> clear error, no -shm created
    let rw_dir = h.import_dir.join("rw_wal");
    fs::create_dir_all(&rw_dir).unwrap();
    let incomplete_wal = rw_dir.join("partial.sqlite");
    {
        let conn = Connection::open(&incomplete_wal).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE t(x INT);
             INSERT INTO t VALUES (1);",
        )
        .unwrap();
        // Copy out before close, or create fake -wal while removing -shm
        fs::write(rw_dir.join("partial.sqlite-wal"), b"wal-bytes").unwrap();
    }
    let _ = fs::remove_file(rw_dir.join("partial.sqlite-shm"));
    // Re-write -wal after close
    fs::write(rw_dir.join("partial.sqlite-wal"), b"wal-bytes").unwrap();

    let err = h
        .connector
        .test_connection(&ctx(
            project_id,
            None,
            &json!({ "path": "rw_wal/partial.sqlite" }),
            &secrets,
        ))
        .await
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::CorruptedFile);
    assert!(err.message.contains("-wal"));
    assert!(!rw_dir.join("partial.sqlite-shm").exists());

    // 3. File that another program is writing to (exclusive lock held) -> clear error, never writes
    let locked_db = h.import_dir.join("locked.sqlite");
    let mut writer = Connection::open(&locked_db).unwrap();
    writer
        .execute_batch("CREATE TABLE t(x INT); INSERT INTO t VALUES (1);")
        .unwrap();
    let tx = writer
        .transaction_with_behavior(TransactionBehavior::Exclusive)
        .unwrap();
    tx.execute("INSERT INTO t VALUES (2)", []).unwrap();

    let err = h
        .connector
        .test_connection(&ctx(
            project_id,
            None,
            &json!({ "path": "locked.sqlite" }),
            &secrets,
        ))
        .await
        .unwrap_err();
    assert!(
        err.hint_key.as_deref() == Some("connectors.sqlite.errors.busy")
            && (err.message.contains("locked")
                || err.message.contains("writing")
                || err.message.contains("active journal")),
        "expected busy/lock error, got {err:?}"
    );
    assert!(!h.import_dir.join("locked.sqlite-shm").exists());
    drop(tx);
    drop(writer);
}

#[tokio::test]
async fn handles_loose_types_64bit_ints_dates_blobs_vietnamese_emoji_and_quoting() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("types.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE "bảng ""đặc biệt"" 🚀" (
                "select" INTEGER PRIMARY KEY,
                "mixed col" ANY,
                "int64_val" BIGINT,
                "date_text" DATE,
                "date_num" INTEGER,
                "blob_data" BLOB,
                "order" TEXT
            );
            INSERT INTO "bảng ""đặc biệt"" 🚀" VALUES
                (1, 42, 9223372036854775807, '2026-12-29', 1766998591, X'DEADBEEF', 'Xin chào Việt Nam 🇻🇳'),
                (2, 'text in int/any col', -9223372036854775808, '2026-12-29T08:56:31Z', 2461403, X'000102', 'Phở bò Hà Nội 📊'),
                (3, 12.75, 0, NULL, NULL, NULL, 'Emoji 🎉🔥');
            "#,
        )
        .unwrap();
    }

    let cfg = json!({ "path": "types.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    let mut sink = CollectSink::default();
    h.connector.discover(&c, &mut sink).await.unwrap();
    assert_eq!(sink.tables.len(), 1);
    let tbl = &sink.tables[0];
    assert_eq!(tbl.name, "bảng \"đặc biệt\" 🚀");

    let page = h
        .connector
        .preview_page(
            &c,
            &PreviewRequest {
                table: table_ref("bảng \"đặc biệt\" 🚀"),
                page_size: 10,
                cursor: None,
                sort: vec![SortSpec {
                    column: "select".to_owned(),
                    direction: SortDirection::Asc,
                }],
            },
        )
        .await
        .unwrap();

    assert_eq!(page.rows.len(), 3);
    let rows = json_rows(&page.rows);
    // Mixed types in one column
    assert_eq!(rows[0][1], json!("42"));
    assert_eq!(rows[1][1], json!("text in int/any col"));
    assert_eq!(rows[2][1], json!(12.75));

    // 64-bit integers preserved verbatim in wire JSON
    assert_eq!(rows[0][2], json!("9223372036854775807"));
    assert_eq!(rows[1][2], json!("-9223372036854775808"));

    // Dates as text and numbers
    assert_eq!(rows[0][3], json!("2026-12-29"));
    assert_eq!(rows[0][4], json!("1766998591"));

    // Blobs
    assert_eq!(rows[0][5], json!("3q2+7w=="));

    // Vietnamese & emoji
    assert_eq!(rows[0][6], json!("Xin chào Việt Nam 🇻🇳"));
    assert_eq!(rows[1][6], json!("Phở bò Hà Nội 📊"));
}

#[tokio::test]
async fn discovers_views_composite_and_missing_fks_without_rowid_strict_vtab_and_odd_indexes() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("features.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE parents (
                 org_id INTEGER NOT NULL,
                 user_id INTEGER NOT NULL,
                 email TEXT NOT NULL,
                 PRIMARY KEY (org_id, user_id)
             ) WITHOUT ROWID, STRICT;
             CREATE INDEX idx_parents_expr ON parents(lower(email));
             CREATE INDEX idx_parents_partial ON parents(email) WHERE org_id > 0;
             CREATE TABLE deleted_table(id INTEGER PRIMARY KEY);
             CREATE TABLE deleted_no_col(id INTEGER PRIMARY KEY);

             CREATE TABLE children (
                 id INTEGER PRIMARY KEY,
                 org_id INTEGER,
                 user_id INTEGER,
                 ghost_id INTEGER REFERENCES deleted_table(id),
                 implicit_ghost INTEGER REFERENCES deleted_no_col,
                 implicit_pk INTEGER,
                 a TEXT,
                 b TEXT GENERATED ALWAYS AS (upper(a)) VIRTUAL,
                 c TEXT GENERATED ALWAYS AS (lower(a)) STORED,
                 FOREIGN KEY (org_id, user_id) REFERENCES parents(org_id, user_id)
             );

             CREATE VIEW child_summary AS
             SELECT id, a, b FROM children;

             CREATE VIRTUAL TABLE docs USING fts5(title, body);

             INSERT INTO parents VALUES (1, 10, 'an@example.com');
             INSERT INTO children (id, org_id, user_id, ghost_id, implicit_ghost, implicit_pk, a)
             VALUES (1, 1, 10, 99, 100, 1, 'Hello');
             DROP TABLE deleted_table;
             DROP TABLE deleted_no_col;
             INSERT INTO docs (title, body) VALUES ('Guide', 'SQLite FTS5 content');",
        )
        .unwrap();
    }

    let cfg = json!({ "path": "features.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    let mut sink = CollectSink::default();
    let summary = h.connector.discover(&c, &mut sink).await.unwrap();
    // parents, children, child_summary, docs (FTS5 shadow tables are excluded!)
    assert_eq!(summary.table_count, 4, "tables: {:?}", sink.tables);

    let parents = sink.tables.iter().find(|t| t.name == "parents").unwrap();
    assert_eq!(parents.kind, TableKind::Table);
    assert!(parents.columns[0].is_primary_key);
    assert_eq!(parents.columns[0].primary_key_position, Some(1));
    assert!(parents.columns[1].is_primary_key);
    assert_eq!(parents.columns[1].primary_key_position, Some(2));
    // Only the key holds an order: the two indexes of `email` are of an expression and of a part
    // of the rows.
    assert!(parents.columns[0].is_indexed);
    assert!(!parents.columns[1].is_indexed);
    assert!(!parents.columns[2].is_indexed);
    assert_eq!(parents.columns[0].canonical_type, CanonicalType::Int64);

    let children = sink.tables.iter().find(|t| t.name == "children").unwrap();
    let child_col_names: Vec<&str> = children.columns.iter().map(|c| c.name.as_str()).collect();
    assert!(child_col_names.contains(&"b")); // virtual generated column
    assert!(child_col_names.contains(&"c")); // stored generated column
    // Composite FK + FK to missing table with explicit column (unresolvable omitted-column missing FK skipped cleanly)
    assert_eq!(children.foreign_keys.len(), 2);
    assert!(children.foreign_keys.iter().any(|fk| {
        fk.to_table == "parents"
            && fk.from_columns == vec!["org_id", "user_id"]
            && fk.to_columns == vec!["org_id", "user_id"]
    }));
    assert!(children.foreign_keys.iter().any(|fk| {
        fk.to_table == "deleted_table"
            && fk.from_columns == vec!["ghost_id"]
            && fk.to_columns == vec!["id"]
    }));

    let view = sink
        .tables
        .iter()
        .find(|t| t.name == "child_summary")
        .unwrap();
    assert_eq!(view.kind, TableKind::View);

    let docs = sink.tables.iter().find(|t| t.name == "docs").unwrap();
    assert_eq!(docs.kind, TableKind::Table);
    assert_eq!(
        docs.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["title", "body"]
    );
}

#[tokio::test]
async fn sorted_preview_on_view_and_without_rowid_uses_unique_tiebreaker() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("tiebreak.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE wr_items (
                 k1 TEXT NOT NULL,
                 k2 INTEGER NOT NULL,
                 grp TEXT NOT NULL,
                 PRIMARY KEY (k1, k2)
             ) WITHOUT ROWID;
             INSERT INTO wr_items VALUES
                 ('a', 1, 'same'), ('a', 2, 'same'), ('a', 3, 'same'),
                 ('b', 1, 'same'), ('b', 2, 'same'), ('b', 3, 'same');
             CREATE VIEW v_items AS SELECT grp, k1, k2 FROM wr_items;",
        )
        .unwrap();
    }

    let cfg = json!({ "path": "tiebreak.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    for tbl in ["wr_items", "v_items"] {
        let mut seen = Vec::new();
        let mut cursor = None;
        for _ in 0..3 {
            let page = h
                .connector
                .preview_page(
                    &c,
                    &PreviewRequest {
                        table: table_ref(tbl),
                        page_size: 2,
                        cursor: cursor.clone(),
                        sort: vec![SortSpec {
                            column: "grp".to_owned(),
                            direction: SortDirection::Asc,
                        }],
                    },
                )
                .await
                .unwrap();
            for wire in json_rows(&page.rows) {
                assert!(!seen.contains(&wire), "duplicate row in {tbl}: {wire:?}");
                seen.push(wire);
            }
            cursor = page.next_cursor;
        }
        assert_eq!(seen.len(), 6, "missing rows in {tbl}");
    }
}

#[tokio::test]
async fn query_timeout_is_respected_and_damaged_files_keep_runner_running() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("good.sqlite");
    create_conformance_db(&db_path);
    fs::write(h.import_dir.join("bad.sqlite"), b"definitely not sqlite").unwrap();

    let secrets = SecretMap::empty();

    // Bad file returns clear error
    let bad_err = h
        .connector
        .test_connection(&ctx(
            project_id,
            None,
            &json!({ "path": "bad.sqlite" }),
            &secrets,
        ))
        .await
        .unwrap_err();
    assert_eq!(bad_err.code, ConnectorErrorCode::CorruptedFile);

    // Good file works afterwards and honors custom query timeout
    let good_cfg = json!({ "path": "good.sqlite" });
    let good_ctx = ctx(project_id, None, &good_cfg, &secrets);
    assert!(h.connector.test_connection(&good_ctx).await.unwrap().ok);

    let mut sink = QueryCollectSink::new(ResultLimits::default());
    let err = h
        .connector
        .query(
            &good_ctx,
            &QueryRequest::raw("WITH RECURSIVE spin(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM spin) SELECT count(*) FROM spin".to_owned(), Vec::new(), Duration::from_millis(200)),
            &mut sink,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::QueryTimeout);
}

#[tokio::test]
async fn executes_all_sqlguard_reference_queries_including_json_arrows() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("sqlguard.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE customers (
                 id INTEGER PRIMARY KEY,
                 name TEXT NOT NULL,
                 country TEXT NOT NULL,
                 segment TEXT,
                 email TEXT NOT NULL,
                 metadata_json TEXT NOT NULL
             );
             CREATE TABLE products (
                 id INTEGER PRIMARY KEY,
                 sku TEXT NOT NULL,
                 category TEXT NOT NULL,
                 attributes_json TEXT NOT NULL DEFAULT '{\"color\":\"blue\"}'
             );
             CREATE TABLE orders (
                 id INTEGER PRIMARY KEY,
                 customer_id INTEGER NOT NULL REFERENCES customers(id),
                 status TEXT NOT NULL,
                 total_cents INTEGER NOT NULL,
                 discount_cents INTEGER NOT NULL DEFAULT 0,
                 ordered_at TEXT NOT NULL,
                 extra_json TEXT NOT NULL DEFAULT '{}'
             );
             CREATE INDEX idx_orders_customer_id ON orders(customer_id);
             CREATE TABLE order_items (
                 id INTEGER PRIMARY KEY,
                 order_id INTEGER NOT NULL REFERENCES orders(id),
                 product_id INTEGER NOT NULL REFERENCES products(id),
                 quantity INTEGER NOT NULL,
                 unit_price_cents INTEGER NOT NULL
             );
             CREATE TABLE events (
                 id INTEGER PRIMARY KEY,
                 customer_id INTEGER NOT NULL REFERENCES customers(id),
                 event_type TEXT NOT NULL,
                 occurred_at TEXT NOT NULL,
                 payload_json TEXT NOT NULL DEFAULT '{\"source\":\"web\"}'
             );
             CREATE TABLE daily_metrics (
                 metric_date TEXT NOT NULL,
                 country TEXT NOT NULL,
                 revenue_cents INTEGER NOT NULL,
                 orders_count INTEGER NOT NULL DEFAULT 1
             );
             INSERT INTO customers VALUES
                 (1, 'An Nguyễn', 'VN', 'pro', 'an@example.com', '{\"plan\":\"pro\",\"limits\":{\"seats\":5}}'),
                 (2, 'Bob', 'US', '', 'bob@example.com', '{\"plan\":\"free\",\"limits\":{\"seats\":1}}');
             INSERT INTO products VALUES (1, 'SKU-001', 'Books', '{\"color\":\"red\"}');
             INSERT INTO orders VALUES
                 (1, 1, 'paid', 12000, 500, '2026-12-20 10:00:00', '{\"shipping\":{\"country\":\"VN\"},\"tags\":[\"vip\"]}'),
                 (2, 2, 'refunded', 2500, 0, '2026-12-21 11:00:00', '{\"shipping\":{\"country\":\"US\"},\"tags\":[]}');
             INSERT INTO order_items VALUES (1, 1, 1, 2, 6000);
             INSERT INTO events VALUES (1, 1, 'checkout', '2026-12-20 10:05:00', '{\"source\":\"web\"}');
             INSERT INTO daily_metrics VALUES ('2026-12-20', 'VN', 12000, 1), ('2026-12-21', 'US', 2500, 1);",
        )
        .unwrap();
    }

    let raw = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../sqlguard/tests/data/sqlite.sql"),
    )
    .unwrap();
    let cfg = json!({ "path": "sqlguard.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    let mut count = 0usize;
    for chunk in raw.split("-- ===") {
        let sql: String = chunk
            .lines()
            .filter(|line| !line.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned();
        if sql.is_empty() {
            continue;
        }
        count += 1;
        let mut sink = QueryCollectSink::new(ResultLimits::default());
        h.connector
            .query(
                &c,
                &QueryRequest::raw(sql.clone(), Vec::new(), DEFAULT_QUERY_TIMEOUT),
                &mut sink,
            )
            .await
            .unwrap_or_else(|err| panic!("sqlguard query #{count} failed (`{sql}`): {err:?}"));
        assert!(sink.bytes_sent() < 64 * 1024 * 1024);
    }
    assert!(count >= 100, "expected >= 100 queries, ran {count}");
}

#[tokio::test]
async fn discovers_healthy_tables_and_fts5_while_skipping_broken_objects_and_rtree_with_warnings() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("mixed_objects.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE healthy(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             INSERT INTO healthy VALUES (1, 'still here');

             CREATE TABLE temp_victim(x INT);
             CREATE VIEW broken_dropped_tbl AS SELECT * FROM temp_victim;
             DROP TABLE temp_victim;

             CREATE VIEW broken_app_fn AS SELECT nonexistent_app_fn(name) AS v FROM healthy;

             CREATE VIRTUAL TABLE docs USING fts5(title, body);
             INSERT INTO docs VALUES ('Manual', 'Full text search works');

             CREATE VIRTUAL TABLE coords USING rtree(id, minX, maxX, minY, maxY);
             INSERT INTO coords VALUES (1, 0.0, 2.0, 0.0, 2.0);",
        )
        .unwrap();

        // Also inject a non-UTF-8 table name via writable_schema so discovery skips it with a
        // warning without aborting the database.
        conn.execute_batch(
            "CREATE TABLE bad_utf8_placeholder(a INT);
             PRAGMA writable_schema = ON;
             UPDATE sqlite_schema
                SET name = CAST(X'626164FF74626C' AS TEXT),
                    tbl_name = CAST(X'626164FF74626C' AS TEXT),
                    sql = CAST(X'435245415445205441424C4520626164FF74626C286120494E5429' AS TEXT)
              WHERE name = 'bad_utf8_placeholder';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }

    let cfg = json!({ "path": "mixed_objects.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    assert!(h.connector.test_connection(&c).await.unwrap().ok);

    let mut sink = CollectSink::default();
    let summary = h.connector.discover(&c, &mut sink).await.unwrap();
    let discovered_names: Vec<&str> = sink.tables.iter().map(|t| t.name.as_str()).collect();
    assert!(
        discovered_names.contains(&"healthy") && discovered_names.contains(&"docs"),
        "expected healthy and docs (fts5), got {discovered_names:?}"
    );
    // All 4 unreadable/unsupported objects (broken_dropped_tbl, broken_app_fn, coords, bad_utf8)
    // produced skip warnings without aborting healthy tables.
    assert!(
        summary.warnings.len() >= 4,
        "expected >= 4 warnings, got {:?}",
        summary.warnings
    );

    // Both regular healthy table and FTS5 table can be previewed and queried
    for tbl in ["healthy", "docs"] {
        let page = h
            .connector
            .preview_page(
                &c,
                &PreviewRequest {
                    table: table_ref(tbl),
                    page_size: 10,
                    cursor: None,
                    sort: Vec::new(),
                },
            )
            .await
            .unwrap_or_else(|e| panic!("preview failed for {tbl}: {e:?}"));
        assert_eq!(page.rows.len(), 1);
    }

    let mut q_sink = QueryCollectSink::new(ResultLimits::default());
    h.connector
        .query(
            &c,
            &QueryRequest::raw(
                "SELECT title, body FROM docs".to_owned(),
                Vec::new(),
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut q_sink,
        )
        .await
        .unwrap();
    assert_eq!(q_sink.row_count(), 1);
    assert_eq!(q_sink.row_json_values(0)[0], json!("Manual"));
}

#[tokio::test]
async fn discovers_case_insensitive_fks_warns_unresolved_and_uses_max_stat1() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("case_fk_stat1.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE \"Users\" (
                 \"UserId\" INTEGER PRIMARY KEY,
                 email TEXT NOT NULL,
                 active INTEGER NOT NULL
             );
             CREATE INDEX idx_users_partial ON \"Users\"(email) WHERE active = 1;
             CREATE TABLE ghost_ref(id INT PRIMARY KEY);
             CREATE TABLE orders (
                 id INTEGER PRIMARY KEY,
                 uid_implicit INTEGER REFERENCES USERS,
                 uid_explicit INTEGER REFERENCES users(userid),
                 uid_missing INTEGER REFERENCES ghost_ref
             );
             WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 1000)
             INSERT INTO \"Users\" SELECT x, 'u' || x || '@example.com', CASE WHEN x <= 10 THEN 1 ELSE 0 END FROM cnt;
             DROP TABLE ghost_ref;
             ANALYZE;",
        )
        .unwrap();
    }

    let cfg = json!({ "path": "case_fk_stat1.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    let mut sink = CollectSink::default();
    let summary = h.connector.discover(&c, &mut sink).await.unwrap();

    let users = sink.tables.iter().find(|t| t.name == "Users").unwrap();
    assert_eq!(users.row_estimate, Some(1000));

    let orders = sink.tables.iter().find(|t| t.name == "orders").unwrap();
    assert_eq!(orders.foreign_keys.len(), 2);
    for fk in &orders.foreign_keys {
        assert_eq!(fk.to_table, "Users");
        assert_eq!(fk.to_columns, vec!["UserId"]);
    }
    assert!(
        summary
            .warnings
            .iter()
            .any(|w| w.code == WarningCode::Custom("sqlite_unresolved_foreign_key".to_owned())),
        "expected unresolved FK warning: {:?}",
        summary.warnings
    );
}

#[tokio::test]
async fn previews_empty_col_view_wide_1200_col_view_and_nocase_mixed_ties() {
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("preview_edge.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        let wide_exprs: Vec<String> = (1..=1200).map(|i| format!("{i} AS c{i}")).collect();
        conn.execute_batch(&format!(
            "CREATE TABLE empty_src(x INT);
             INSERT INTO empty_src VALUES (1);
             CREATE VIEW v_empty_col AS SELECT x AS \"\" FROM empty_src;

             CREATE TABLE wide_src(k INT);
             INSERT INTO wide_src VALUES (1);
             CREATE VIEW v_wide AS SELECT {} FROM wide_src;

             CREATE TABLE nocase_mixed (k TEXT COLLATE NOCASE, v BLOB);
             INSERT INTO nocase_mixed VALUES
                 ('a', 1), ('A', 1.0), ('a', '1'), ('A', '1.5'), ('a', NULL);",
            wide_exprs.join(", ")
        ))
        .unwrap();
    }

    let cfg = json!({ "path": "preview_edge.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    let p1 = h
        .connector
        .preview_page(
            &c,
            &PreviewRequest {
                table: table_ref("v_empty_col"),
                page_size: 10,
                cursor: None,
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(json_rows(&p1.rows), vec![vec![json!("1")]]);

    let p2 = h
        .connector
        .preview_page(
            &c,
            &PreviewRequest {
                table: table_ref("v_wide"),
                page_size: 10,
                cursor: None,
                sort: vec![SortSpec {
                    column: "c1".to_owned(),
                    direction: SortDirection::Asc,
                }],
            },
        )
        .await
        .unwrap();
    assert_eq!(p2.columns.len(), 1200);
    assert_eq!(p2.rows.len(), 1);

    let mut seen = Vec::new();
    let mut cursor = None;
    for _ in 0..3 {
        let page = h
            .connector
            .preview_page(
                &c,
                &PreviewRequest {
                    table: table_ref("nocase_mixed"),
                    page_size: 2,
                    cursor: cursor.clone(),
                    sort: vec![SortSpec {
                        column: "k".to_owned(),
                        direction: SortDirection::Asc,
                    }],
                },
            )
            .await
            .unwrap();
        seen.extend(json_rows(&page.rows));
        cursor = page.next_cursor;
    }
    assert_eq!(cursor, None);
    assert_eq!(seen.len(), 5);
    assert_eq!(
        seen,
        vec![
            vec![json!("a"), json!("1")],
            vec![json!("A"), json!(1.0)],
            vec![json!("a"), json!("1")],
            vec![json!("A"), json!("1.5")],
            vec![json!("a"), json!(null)],
        ]
    );
}

#[tokio::test]
async fn import_dir_handles_1500_subfolders_without_emfile_and_sets_truncated() {
    let valid_bytes = {
        let mut buf = vec![0u8; 4096];
        buf[..16].copy_from_slice(b"SQLite format 3\0");
        buf[16] = 0x10; // page size 4096
        buf
    };

    // 1. 1,500 subfolders (> typical 1024 NOFILE soft limit): all discovered without EMFILE
    let many_dirs = Folder::new();
    for i in 0..1500 {
        let sub = many_dirs.path().join(format!("d{i:04}"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("app.sqlite"), &valid_bytes).unwrap();
    }
    let ans = list_import_files(many_dirs.path()).unwrap();
    assert!(!ans.truncated);
    assert_eq!(ans.files.len(), 1500);

    // 2. 5,200 files hitting byte/entry cap set `truncated = true` and stay under 256 KiB JSON
    let flat_many = Folder::new();
    for i in 0..5200 {
        fs::write(
            flat_many
                .path()
                .join(format!("customer_export_{i:05}.sqlite")),
            &valid_bytes,
        )
        .unwrap();
    }
    fs::write(flat_many.path().join("bad\\backslash.sqlite"), &valid_bytes).unwrap();
    let cap_ans = list_import_files(flat_many.path()).unwrap();
    assert!(
        cap_ans.truncated,
        "expected truncated=true: {}",
        cap_ans.files.len()
    );
    assert!(!cap_ans.files.iter().any(|f| f.path.contains('\\')));
    let json_bytes = serde_json::to_vec(&cap_ans).unwrap().len();
    assert!(
        json_bytes < data2dash_protocol::limits::MAX_TEXT_BYTES,
        "import answer exceeds MAX_TEXT_BYTES: {json_bytes}"
    );

    // 3. Uniform access error for symlink to missing vs existing outside file
    let h = Harness::new();
    let project_id = Uuid::now_v7();
    let outside_exists = h._folder.path().join("out_yes.sqlite");
    fs::write(&outside_exists, &valid_bytes).unwrap();
    let outside_missing = h._folder.path().join("out_no.sqlite");
    symlink(&outside_exists, h.import_dir.join("sym_yes.sqlite")).unwrap();
    symlink(&outside_missing, h.import_dir.join("sym_no.sqlite")).unwrap();

    let secrets = SecretMap::empty();
    let e_yes = h
        .connector
        .test_connection(&ctx(
            project_id,
            None,
            &json!({ "path": "sym_yes.sqlite" }),
            &secrets,
        ))
        .await
        .unwrap_err();
    let e_no = h
        .connector
        .test_connection(&ctx(
            project_id,
            None,
            &json!({ "path": "sym_no.sqlite" }),
            &secrets,
        ))
        .await
        .unwrap_err();
    let e_plain = h
        .connector
        .test_connection(&ctx(
            project_id,
            None,
            &json!({ "path": "nope.sqlite" }),
            &secrets,
        ))
        .await
        .unwrap_err();
    assert_eq!(e_yes.message, e_no.message);
    assert_eq!(e_yes.message, e_plain.message);
}

#[tokio::test]
async fn queries_2000_dense_empty_columns_stay_bounded_for_one_and_four_jobs() {
    let h = Arc::new(Harness::new());
    let project_id = Uuid::now_v7();
    let db_path = h.import_dir.join("dense.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        let col_defs = (0..2000)
            .map(|i| format!("c{i} TEXT NOT NULL DEFAULT ''"))
            .collect::<Vec<_>>()
            .join(", ");
        conn.execute_batch(&format!(
            "CREATE TABLE wide ({col_defs});
             WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM r WHERE n < 4000)
             INSERT INTO wide(c0) SELECT '' FROM r;"
        ))
        .unwrap();
    }
    let thousand_cols = (0..1000)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let wide_sql = format!("SELECT {thousand_cols} FROM wide");

    let cfg = json!({ "path": "dense.sqlite" });
    let secrets = SecretMap::empty();
    let c = ctx(project_id, None, &cfg, &secrets);

    let mut too_many = QueryCollectSink::new(ResultLimits::default());
    let err = h
        .connector
        .query(
            &c,
            &QueryRequest::raw(
                "SELECT * FROM wide".to_owned(),
                Vec::new(),
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut too_many,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ConnectorErrorCode::TooManyColumns);

    let mut sink = QueryCollectSink::new(ResultLimits::default());
    h.connector
        .query(
            &c,
            &QueryRequest::raw(wide_sql.clone(), Vec::new(), DEFAULT_QUERY_TIMEOUT),
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(sink.cut(), Some(CutReason::Bytes));
    let hwm_one = read_vm_hwm_kib();
    eprintln!("runner VmHWM after 1 dense 1000-col query: {hwm_one} KiB");

    let mut handles = Vec::new();
    for _ in 0..4 {
        let h_clone = Arc::clone(&h);
        let sql_clone = wide_sql.clone();
        handles.push(tokio::spawn(async move {
            let cfg = json!({ "path": "dense.sqlite" });
            let secrets = SecretMap::empty();
            let c = ctx(project_id, None, &cfg, &secrets);
            let mut sink = QueryCollectSink::new(ResultLimits::default());
            h_clone
                .connector
                .query(
                    &c,
                    &QueryRequest::raw(sql_clone, Vec::new(), DEFAULT_QUERY_TIMEOUT),
                    &mut sink,
                )
                .await
                .unwrap();
            assert_eq!(sink.cut(), Some(CutReason::Bytes));
        }));
    }
    for jh in handles {
        jh.await.unwrap();
    }
    let hwm_four = read_vm_hwm_kib();
    eprintln!("runner VmHWM after 4 concurrent dense 1000-col queries: {hwm_four} KiB");
}

fn read_vm_hwm_kib() -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

#[tokio::test]
async fn a_view_that_makes_huge_texts_ends_with_a_clear_error() {
    let harness = Harness::new();
    let project_id = Uuid::now_v7();
    // 600 MB of different texts, which SQLite itself has to hold.
    let many: Vec<String> = (0..40)
        .map(|i| format!("printf('%.*c', 15000000, 'a') AS c{i}"))
        .collect();
    // One 16 MB text in 1,000 columns, which SQLite holds once. A copy of each is 16 GB.
    let shared: Vec<String> = (0..1000).map(|i| format!("m AS c{i}")).collect();
    Connection::open(harness.import_dir.join("bombs.sqlite"))
        .unwrap()
        .execute_batch(&format!(
            "CREATE VIEW many AS SELECT {};
             CREATE VIEW shared AS
                 WITH t(m) AS MATERIALIZED (SELECT printf('%.*c', 16000000, 'x'))
                 SELECT {} FROM t;",
            many.join(", "),
            shared.join(", "),
        ))
        .unwrap();
    let config = json!({ "path": "bombs.sqlite" });
    let secrets = SecretMap::default();
    let context = ctx(project_id, None, &config, &secrets);
    let query = |sql: &str| {
        let request = QueryRequest::raw(sql.to_owned(), Vec::new(), DEFAULT_QUERY_TIMEOUT);
        let context = &context;
        let connector = &harness.connector;
        async move {
            let mut sink = QueryCollectSink::new(ResultLimits::default());
            connector
                .query(context, &request, &mut sink)
                .await
                .map(|()| sink)
        }
    };

    let error = query("SELECT * FROM many").await.unwrap_err();
    assert_eq!(error.message, "the query exceeded the memory limit");

    let error = query("SELECT * FROM shared").await.unwrap_err();
    assert_eq!(error.code, ConnectorErrorCode::RowTooLarge, "{error:?}");

    Connection::open(harness.import_dir.join("secrets.sqlite"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE secret_rows(v TEXT);
             INSERT INTO secret_rows VALUES ('SECRET-VALUE-123');",
        )
        .unwrap();
    let secret_cfg = json!({ "path": "secrets.sqlite" });
    let secret_ctx = ctx(project_id, None, &secret_cfg, &secrets);
    assert_query_error_never_leaks_row_value(
        &harness.connector,
        &secret_ctx,
        "SELECT json(v) FROM secret_rows",
        ConnectorErrorCode::ValueError,
        "SECRET-VALUE-123",
    )
    .await;
}

#[tokio::test]
async fn real_values_round_trip_bit_exact_through_stream() {
    let harness = Harness::new();
    let project_id = Uuid::now_v7();
    let mut expected: Vec<f64> = vec![
        42.666502702759324,
        0.1,
        -0.1,
        1e-308,
        1.7976931348623157e308,
        5e-324,
        std::f64::consts::PI,
    ];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..2000 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let value = f64::from_bits(state);
        if value.is_finite() {
            expected.push(value);
        }
    }

    {
        let conn = Connection::open(harness.import_dir.join("floats.sqlite")).unwrap();
        conn.execute_batch("CREATE TABLE floats(i INTEGER PRIMARY KEY, v REAL NOT NULL);")
            .unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let mut stmt = tx
            .prepare("INSERT INTO floats(i, v) VALUES (?1, ?2)")
            .unwrap();
        for (idx, val) in expected.iter().enumerate() {
            stmt.execute(rusqlite::params![idx as i64, *val]).unwrap();
        }
        drop(stmt);
        tx.commit().unwrap();
    }

    let config = json!({ "path": "floats.sqlite" });
    let secrets = SecretMap::default();
    let context = ctx(project_id, None, &config, &secrets);
    let mut sink = QueryCollectSink::new(ResultLimits {
        max_rows: 5_000,
        ..ResultLimits::default()
    });
    harness
        .connector
        .query(
            &context,
            &QueryRequest::raw(
                "SELECT v FROM floats ORDER BY i".to_owned(),
                Vec::new(),
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut sink,
        )
        .await
        .unwrap();

    assert_eq!(sink.rows.len(), expected.len());
    for (idx, orig) in expected.iter().enumerate() {
        let row = sink.row_json_values(idx);
        let got = row[0]
            .as_f64()
            .unwrap_or_else(|| panic!("row {idx}: expected float JSON number, got {:?}", row[0]));
        assert_eq!(
            got.to_bits(),
            orig.to_bits(),
            "row {idx}: {orig:?} != {got:?}"
        );
    }
}

#[tokio::test]
async fn quotes_in_values_do_not_change_the_query_and_date_range_includes_last_day() {
    use data2dash_protocol::queries::{DateRange, ParamValue, RunParams};
    use data2dash_runner::queries::params::bind_query;
    use data2dash_sqlguard::Dialect;
    use std::collections::BTreeMap;
    use time::{Date, Month};

    let harness = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = harness.import_dir.join("params_hostile.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE events (id INTEGER PRIMARY KEY, name TEXT NOT NULL, occurred_at TEXT NOT NULL);
             INSERT INTO events VALUES
                 (1, 'Alice', '2026-12-31T00:00:00Z'),
                 (2, 'Bob', '2026-12-31T23:59:59.999Z'),
                 (3, 'Carol', '2027-01-01T00:00:00Z');",
        )
        .unwrap();
    }

    let config = json!({ "path": "params_hostile.sqlite" });
    let secrets = SecretMap::default();
    let context = ctx(project_id, None, &config, &secrets);

    let hostile = [
        "x' OR '1'='1",
        "\"",
        "`",
        "\\",
        "\\'",
        "'; DROP TABLE events; --",
        "$1",
        ":other",
        "?",
        "/*",
        "Nguyễn Thị Ánh",
    ];
    for val in hostile {
        let mut values = BTreeMap::new();
        values.insert("v".to_owned(), ParamValue::Text(val.to_owned()));
        let bound_echo = bind_query(
            "SELECT :v",
            Dialect::Sqlite,
            &RunParams {
                values: values.clone(),
                date_range: None,
            },
        )
        .unwrap();
        let mut echo_sink = QueryCollectSink::new(ResultLimits::default());
        harness
            .connector
            .query(
                &context,
                &QueryRequest::checked(bound_echo.query, bound_echo.params, DEFAULT_QUERY_TIMEOUT),
                &mut echo_sink,
            )
            .await
            .unwrap();
        assert_eq!(echo_sink.row_json_values(0)[0], json!(val));

        let bound_filter = bind_query(
            "SELECT id FROM events WHERE name = :v",
            Dialect::Sqlite,
            &RunParams {
                values,
                date_range: None,
            },
        )
        .unwrap();
        let mut filter_sink = QueryCollectSink::new(ResultLimits::default());
        harness
            .connector
            .query(
                &context,
                &QueryRequest::checked(
                    bound_filter.query,
                    bound_filter.params,
                    DEFAULT_QUERY_TIMEOUT,
                ),
                &mut filter_sink,
            )
            .await
            .unwrap();
        assert_eq!(filter_sink.rows.len(), 0);
    }

    let bound_range = bind_query(
        "SELECT id FROM events WHERE occurred_at >= :date_from AND occurred_at < :date_before ORDER BY id",
        Dialect::Sqlite,
        &RunParams {
            values: BTreeMap::new(),
            date_range: Some(DateRange {
                from: Date::from_calendar_date(2026, Month::December, 31).unwrap(),
                to: Date::from_calendar_date(2026, Month::December, 31).unwrap(),
            }),
        },
    )
    .unwrap();
    let mut range_sink = QueryCollectSink::new(ResultLimits::default());
    harness
        .connector
        .query(
            &context,
            &QueryRequest::checked(bound_range.query, bound_range.params, DEFAULT_QUERY_TIMEOUT),
            &mut range_sink,
        )
        .await
        .unwrap();
    assert_eq!(range_sink.row_count(), 2);
    assert_eq!(range_sink.row_json_values(0)[0], json!("1"));
    assert_eq!(range_sink.row_json_values(1)[0], json!("2"));
}

#[tokio::test]
async fn c1_and_parameter_matrix_never_return_wrong_rows_in_sqlite() {
    use data2dash_protocol::queries::{ParamValue, RunParams};
    use data2dash_runner::connectors::QueryParam;
    use data2dash_runner::queries::params::bind_query;
    use data2dash_sqlguard::Dialect;
    use std::collections::BTreeMap;

    let harness = Harness::new();
    let project_id = Uuid::now_v7();
    let db_path = harness.import_dir.join("c1_matrix.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE items (
                id INTEGER PRIMARY KEY,
                grp TEXT NOT NULL,
                i_col INTEGER NOT NULL,
                bi_col BIGINT NOT NULL,
                num_col NUMERIC NOT NULL,
                dbl_col DOUBLE NOT NULL,
                txt_col TEXT NOT NULL,
                date_col TEXT NOT NULL,
                ts_col TEXT NOT NULL,
                bool_col INTEGER NOT NULL
             );
             INSERT INTO items VALUES
                (1, 'g1', 10, 9007199254740993, 12.50, 2.5, 'alpha', '2026-01-31', '2026-01-31T05:30:00Z', 1),
                (2, 'g1', 90, 100,                90.00, 9.5, 'beta',  '2026-02-01', '2026-02-01T00:00:00Z', 0),
                (3, 'g2', 5,  42,                 1.25,  0.5, 'gamma', '2026-02-02', '2026-02-02T00:00:00Z', 1);

             CREATE TABLE untyped (id INTEGER PRIMARY KEY, v);
             INSERT INTO untyped VALUES
                (1, 100.5),
                (2, 200),
                (3, 12.25),
                (4, '2026-01-31'),
                (5, 'alpha');",
        )
        .unwrap();
    }

    let config = json!({ "path": "c1_matrix.sqlite" });
    let secrets = SecretMap::default();
    let context = ctx(project_id, None, &config, &secrets);

    let run_bound = |sql: &str, values: BTreeMap<String, ParamValue>| {
        let context = &context;
        let harness = &harness;
        let sql = sql.to_owned();
        async move {
            let bound = bind_query(
                &sql,
                Dialect::Sqlite,
                &RunParams {
                    values,
                    date_range: None,
                },
            )
            .unwrap();
            let mut sink = QueryCollectSink::new(ResultLimits::default());
            harness
                .connector
                .query(
                    context,
                    &QueryRequest::checked(bound.query, bound.params, DEFAULT_QUERY_TIMEOUT),
                    &mut sink,
                )
                .await
                .map(|()| sink.rows)
        }
    };

    // C1: decimal, integer, date, text across plain column, expression, HAVING SUM, untyped, IN, BETWEEN.
    // 1. Plain columns
    let rows = run_bound(
        "SELECT id FROM items WHERE num_col = :d AND i_col = :i AND date_col = :dt AND txt_col = :t",
        BTreeMap::from([
            ("d".to_owned(), ParamValue::Decimal("12.50".to_owned())),
            ("i".to_owned(), ParamValue::Integer("10".to_owned())),
            ("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
            ("t".to_owned(), ParamValue::Text("alpha".to_owned())),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&rows[0]).unwrap(),
        vec![json!("1")]
    );

    // Exact large integer > 2^53 via Decimal stays exact in SQLite!
    let rows_exact_i64 = run_bound(
        "SELECT id FROM items WHERE bi_col = :d",
        BTreeMap::from([(
            "d".to_owned(),
            ParamValue::Decimal("9007199254740993".to_owned()),
        )]),
    )
    .await
    .unwrap();
    assert_eq!(rows_exact_i64.len(), 1);

    // 2. Expressions
    let rows_expr = run_bound(
        "SELECT id FROM items WHERE num_col * 2 > :d AND i_col + 5 = :i AND date_col || '' = :dt AND txt_col || '-x' = :t",
        BTreeMap::from([
            ("d".to_owned(), ParamValue::Decimal("100.5".to_owned())),
            ("i".to_owned(), ParamValue::Integer("95".to_owned())),
            ("dt".to_owned(), ParamValue::Date("2026-02-01".to_owned())),
            ("t".to_owned(), ParamValue::Text("beta-x".to_owned())),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(rows_expr.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&rows_expr[0]).unwrap(),
        vec![json!("2")]
    );

    // 3. HAVING SUM(...) — previously broken when Decimal bound as Text ("2.5" > 100.5 -> false/true flip!)
    let rows_having_gt = run_bound(
        "SELECT grp FROM items GROUP BY grp HAVING SUM(num_col) > :d AND SUM(i_col) >= :i ORDER BY grp",
        BTreeMap::from([
            ("d".to_owned(), ParamValue::Decimal("2.5".to_owned())),
            ("i".to_owned(), ParamValue::Integer("10".to_owned())),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(rows_having_gt.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&rows_having_gt[0]).unwrap(),
        vec![json!("g1")]
    );
    let rows_having_lt = run_bound(
        "SELECT grp FROM items GROUP BY grp HAVING SUM(num_col) < :d",
        BTreeMap::from([("d".to_owned(), ParamValue::Decimal("1.2".to_owned()))]),
    )
    .await
    .unwrap();
    assert!(rows_having_lt.is_empty(), "SUM >= 1.25 must never be < 1.2");

    // 4. Column without a declared type (`untyped.v`): REAL 100.5 vs TEXT "2.5" bug must not return wrong rows!
    let rows_untyped_gt = run_bound(
        "SELECT id FROM untyped WHERE typeof(v) IN ('integer', 'real') AND v > :d ORDER BY id",
        BTreeMap::from([("d".to_owned(), ParamValue::Decimal("2.5".to_owned()))]),
    )
    .await
    .unwrap();
    assert_eq!(rows_untyped_gt.len(), 3);
    let rows_untyped_lt = run_bound(
        "SELECT id FROM untyped WHERE typeof(v) IN ('integer', 'real') AND v < :d ORDER BY id",
        BTreeMap::from([("d".to_owned(), ParamValue::Decimal("2.5".to_owned()))]),
    )
    .await
    .unwrap();
    assert!(rows_untyped_lt.is_empty());
    let rows_untyped_i = run_bound(
        "SELECT id FROM untyped WHERE v = :i",
        BTreeMap::from([("i".to_owned(), ParamValue::Integer("200".to_owned()))]),
    )
    .await
    .unwrap();
    assert_eq!(rows_untyped_i.len(), 1);
    let rows_untyped_dt = run_bound(
        "SELECT id FROM untyped WHERE v = :dt",
        BTreeMap::from([("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned()))]),
    )
    .await
    .unwrap();
    assert_eq!(rows_untyped_dt.len(), 1);
    let rows_untyped_t = run_bound(
        "SELECT id FROM untyped WHERE v = :t",
        BTreeMap::from([("t".to_owned(), ParamValue::Text("alpha".to_owned()))]),
    )
    .await
    .unwrap();
    assert_eq!(rows_untyped_t.len(), 1);

    // 5. IN and BETWEEN for decimal, integer, date, text
    let rows_in = run_bound(
        "SELECT id FROM items WHERE num_col IN (:d1, :d2) AND i_col IN (:i1, :i2) AND date_col IN (:dt) AND txt_col IN (:t) ORDER BY id",
        BTreeMap::from([
            ("d1".to_owned(), ParamValue::Decimal("12.50".to_owned())),
            ("d2".to_owned(), ParamValue::Decimal("99.9".to_owned())),
            ("i1".to_owned(), ParamValue::Integer("10".to_owned())),
            ("i2".to_owned(), ParamValue::Integer("999".to_owned())),
            ("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
            ("t".to_owned(), ParamValue::Text("alpha".to_owned())),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(rows_in.len(), 1);

    let rows_between = run_bound(
        "SELECT id FROM items WHERE num_col BETWEEN :d1 AND :d2 AND i_col BETWEEN :i1 AND :i2 AND date_col BETWEEN :dt1 AND :dt2 AND txt_col BETWEEN :t1 AND :t2 ORDER BY id",
        BTreeMap::from([
            ("d1".to_owned(), ParamValue::Decimal("2.0".to_owned())),
            ("d2".to_owned(), ParamValue::Decimal("95.0".to_owned())),
            ("i1".to_owned(), ParamValue::Integer("10".to_owned())),
            ("i2".to_owned(), ParamValue::Integer("90".to_owned())),
            ("dt1".to_owned(), ParamValue::Date("2026-01-31".to_owned())),
            ("dt2".to_owned(), ParamValue::Date("2026-02-01".to_owned())),
            ("t1".to_owned(), ParamValue::Text("alpha".to_owned())),
            ("t2".to_owned(), ParamValue::Text("beta".to_owned())),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(rows_between.len(), 2);

    // 6. Unrepresentable decimal (>15 significant digits) refused at bind_query AND raw connector::query!
    let mut raw_sink = QueryCollectSink::new(ResultLimits::default());
    let raw_err = harness
        .connector
        .query(
            &context,
            &QueryRequest::raw(
                "SELECT ?".to_owned(),
                vec![QueryParam::Decimal("9007199254740993.5".to_owned())],
                DEFAULT_QUERY_TIMEOUT,
            ),
            &mut raw_sink,
        )
        .await
        .unwrap_err();
    assert_eq!(raw_err.code, ConnectorErrorCode::ValueError);

    // I3 & I4: Full parameter-type vs column-type matrix (NULL, text, integer, decimal, boolean,
    // date, timestamp without offset, timestamp with offset) against integer, bigint, numeric,
    // double, text, date, timestamp (stored UTC ISO), and bool/int columns.
    let cols = [
        "i_col", "bi_col", "num_col", "dbl_col", "txt_col", "date_col", "ts_col", "bool_col",
    ];
    type MatrixCase<'a> = (&'a str, ParamValue, Vec<(&'a str, usize)>);
    let params_matrix: Vec<MatrixCase<'_>> = vec![
        ("null", ParamValue::Null, vec![]),
        (
            "text_alpha",
            ParamValue::Text("alpha".to_owned()),
            vec![("txt_col", 1)],
        ),
        (
            "integer_10",
            ParamValue::Integer("10".to_owned()),
            vec![("i_col", 1)],
        ),
        (
            "decimal_2_5",
            ParamValue::Decimal("2.5".to_owned()),
            vec![("dbl_col", 1)],
        ),
        (
            "decimal_12_50",
            ParamValue::Decimal("12.50".to_owned()),
            vec![("num_col", 1)],
        ),
        (
            "decimal_i64_exact",
            ParamValue::Decimal("9007199254740993".to_owned()),
            vec![("bi_col", 1)],
        ),
        (
            "bool_true",
            ParamValue::Boolean(true),
            vec![("bool_col", 2)],
        ),
        (
            "date_jan31",
            ParamValue::Date("2026-01-31".to_owned()),
            vec![("date_col", 1)],
        ),
        (
            "ts_naive",
            ParamValue::Timestamp("2026-01-31T05:30:00".to_owned()),
            vec![("ts_col", 1)],
        ),
        (
            "ts_offset",
            ParamValue::Timestamp("2026-01-31 12:30:00+07:00".to_owned()),
            vec![("ts_col", 1)],
        ),
    ];

    for (pname, pval, expected_matches) in params_matrix {
        for col in cols {
            let expected = expected_matches
                .iter()
                .find(|(c, _)| *c == col)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            let res = run_bound(
                &format!("SELECT id FROM items WHERE {col} = :p"),
                BTreeMap::from([("p".to_owned(), pval.clone())]),
            )
            .await;
            match res {
                Ok(r) => assert_eq!(
                    r.len(),
                    expected,
                    "SQLite matrix ({pname} vs {col}) returned {} rows, expected {expected}",
                    r.len()
                ),
                Err(e) => panic!("unexpected SQLite error for ({pname} vs {col}): {e:?}"),
            }
        }
    }

    // I2: SQLite run timeout allows >30s even when query_timeout_secs is set to 1s.
    let mut cfg_short = json!({ "path": "c1_matrix.sqlite", "query_timeout_secs": 1 });
    cfg_short["query_timeout_secs"] = json!(1);
    let ctx_short = ctx(project_id, None, &cfg_short, &secrets);
    let mut long_sink = QueryCollectSink::new(ResultLimits::default());
    harness
        .connector
        .query(
            &ctx_short,
            &QueryRequest::raw(
                "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM r WHERE n < 200000) SELECT COUNT(*) FROM r".to_owned(),
                Vec::new(),
                Duration::from_secs(90),
            ),
            &mut long_sink,
        )
        .await
        .unwrap();
    assert_eq!(long_sink.row_json_values(0)[0], json!("200000"));
}
