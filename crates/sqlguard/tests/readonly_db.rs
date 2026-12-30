//! Integration tests for:
//! - Criterion 3: with `sqlguard::check` switched off, the read-only database user
//!   and read-only transaction still refuse every write with the expected database
//!   error code (not a missing table or syntax error).
//! - Analytic query execution: every query in `tests/data/*.sql` is checked by
//!   `sqlguard::check` and its cleaned [`Checked::sql`] is executed on the real
//!   database.
//! - Attack validity: representative attacks are verified to be valid SQL on the
//!   real database so attack tests do not pass merely because of syntax errors.
//!
//! SQLite tests run unconditionally using an isolated temporary database file.
//! PostgreSQL and MySQL tests are `#[ignore]` by default and run against real
//! containers when `SQLGUARD_TEST_PG_ADMIN_URL` / `SQLGUARD_TEST_PG_RO_URL` and
//! `SQLGUARD_TEST_MYSQL_ADMIN_URL` / `SQLGUARD_TEST_MYSQL_RO_URL` are set, and
//! `MariaDB` with `SQLGUARD_TEST_MARIADB_ADMIN_URL` / `SQLGUARD_TEST_MARIADB_RO_URL`.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use data2dash_sqlguard::{Dialect, ErrorCode, check};
use rusqlite::{Connection, ErrorCode as SqliteErrorCode, OpenFlags};
use sqlx::{MySqlPool, PgPool};

fn load_queries(raw: &'static str) -> Vec<&'static str> {
    raw.split("-- ===")
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .collect()
}

fn temp_sqlite_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "data2dash_sqlguard_{tag}_{}_{}.sqlite3",
        std::process::id(),
        nanos
    ))
}

const SQLITE_SCHEMA: &str = "
    CREATE TABLE customers (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        email TEXT NOT NULL,
        country TEXT NOT NULL,
        segment TEXT,
        created_at TEXT NOT NULL,
        metadata_json TEXT NOT NULL
    );
    CREATE TABLE products (
        id INTEGER PRIMARY KEY,
        sku TEXT NOT NULL,
        name TEXT NOT NULL,
        category TEXT NOT NULL,
        price_cents INTEGER NOT NULL,
        attributes_json TEXT NOT NULL
    );
    CREATE TABLE orders (
        id INTEGER PRIMARY KEY,
        customer_id INTEGER NOT NULL,
        status TEXT NOT NULL,
        total_cents INTEGER NOT NULL,
        discount_cents INTEGER NOT NULL,
        ordered_at TEXT NOT NULL,
        extra_json TEXT NOT NULL
    );
    CREATE TABLE order_items (
        id INTEGER PRIMARY KEY,
        order_id INTEGER NOT NULL,
        product_id INTEGER NOT NULL,
        quantity INTEGER NOT NULL,
        unit_price_cents INTEGER NOT NULL
    );
    CREATE TABLE events (
        id INTEGER PRIMARY KEY,
        customer_id INTEGER NOT NULL,
        event_type TEXT NOT NULL,
        occurred_at TEXT NOT NULL,
        payload_json TEXT NOT NULL
    );
    CREATE TABLE daily_metrics (
        metric_date TEXT NOT NULL,
        country TEXT NOT NULL,
        revenue_cents INTEGER NOT NULL,
        orders_count INTEGER NOT NULL,
        active_users INTEGER NOT NULL
    );

    INSERT INTO customers VALUES
        (1, 'Alice', 'alice@example.com', 'US', 'enterprise', '2026-01-01T00:00:00Z', '{\"plan\":\"pro\",\"limits\":{\"seats\":5}}'),
        (2, 'Binh', 'binh@example.com', 'VN', 'startup', '2026-02-01T00:00:00Z', '{\"plan\":\"starter\",\"limits\":{\"seats\":2}}');
    INSERT INTO products VALUES
        (1, 'SKU-100', 'Analytics Pro', 'software', 9900, '{\"color\":\"blue\"}'),
        (2, 'SKU-200', 'Data Connector', 'addon', 2500, '{\"color\":\"green\"}');
    INSERT INTO orders VALUES
        (1, 1, 'paid', 12400, 500, '2026-02-10T12:00:00Z', '{\"priority\":true,\"tags\":[\"vip\"],\"shipping\":{\"country\":\"US\"}}'),
        (2, 2, 'pending', 2500, 0, '2026-02-11T15:30:00Z', '{\"priority\":false,\"tags\":[],\"shipping\":{\"country\":\"VN\"}}');
    INSERT INTO order_items VALUES
        (1, 1, 1, 1, 9900),
        (2, 1, 2, 1, 2500),
        (3, 2, 2, 1, 2500);
    INSERT INTO events VALUES
        (1, 1, 'checkout', '2026-02-10T11:55:00Z', '{\"source\":\"web\"}'),
        (2, 2, 'page_view', '2026-02-11T15:00:00Z', '{\"source\":\"mobile\"}');
    INSERT INTO daily_metrics VALUES
        ('2026-02-10', 'US', 12400, 1, 10),
        ('2026-02-11', 'VN', 2500, 1, 5);
    CREATE INDEX idx_orders_customer_id ON orders(customer_id);
";

#[test]
fn sqlite_read_only_refuses_writes_and_runs_all_analytic_queries() {
    let db_path = temp_sqlite_path("ro");
    let _cleanup = TempFileGuard(db_path.clone());

    {
        let rw = Connection::open(&db_path).expect("open rw sqlite");
        rw.execute_batch(SQLITE_SCHEMA).expect("seed sqlite schema");
    }

    let ro = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open ro sqlite");
    ro.execute_batch("PRAGMA query_only = ON;")
        .expect("enable query_only");

    // Sanity check: target tables exist and are readable (so write failures below
    // cannot be caused by missing tables).
    let order_cnt: i64 = ro
        .query_row("SELECT COUNT(*) FROM orders", [], |r| r.get(0))
        .expect("orders table must exist");
    assert_eq!(order_cnt, 2);

    // Criterion 3: check switched off, read-only SQLite still refuses every write
    // specifically with SQLITE_READONLY (M4: check the exact error code).
    let write_attempts = [
        "INSERT INTO customers VALUES (99, 'Evil', 'e@example.com', 'US', 'free', '2026-01-01', '{}')",
        "UPDATE orders SET total_cents = 0 WHERE id = 1",
        "DELETE FROM orders WHERE id = 1",
        "REPLACE INTO customers VALUES (1, 'Evil', 'e@example.com', 'US', 'free', '2026-01-01', '{}')",
        "CREATE TABLE hacked (id INTEGER)",
        "DROP TABLE orders",
        "ALTER TABLE orders ADD COLUMN hacked INTEGER",
        "VACUUM",
    ];
    for sql in write_attempts {
        let err = ro.execute_batch(sql).expect_err(&format!(
            "read-only SQLite unexpectedly accepted write: {sql}"
        ));
        match err {
            rusqlite::Error::SqliteFailure(ffi_err, _) => {
                assert_eq!(
                    ffi_err.code,
                    SqliteErrorCode::ReadOnly,
                    "expected SQLITE_READONLY for {sql}, got {ffi_err:?}"
                );
            }
            other => panic!("expected SqliteFailure(ReadOnly) for {sql}, got {other:?}"),
        }
    }

    // Validate all 100+ analytic queries pass sqlguard AND their cleaned SQL
    // executes cleanly on real SQLite.
    let queries = load_queries(include_str!("data/sqlite.sql"));
    assert!(queries.len() >= 100);
    for (idx, sql) in queries.iter().enumerate() {
        let checked = check(sql, Dialect::Sqlite)
            .unwrap_or_else(|e| panic!("sqlite query #{} failed sqlguard: {e}\n{sql}", idx + 1));
        let mut stmt = ro
            .prepare(checked.sql())
            .unwrap_or_else(|e| panic!("sqlite query #{} failed prepare: {e}\n{sql}", idx + 1));
        let mut rows = stmt
            .query([])
            .unwrap_or_else(|e| panic!("sqlite query #{} failed exec: {e}\n{sql}", idx + 1));
        while let Some(_row) = rows
            .next()
            .unwrap_or_else(|e| panic!("sqlite query #{} failed step: {e}\n{sql}", idx + 1))
        {
        }
    }
}

#[test]
fn sqlite_attacks_are_valid_sql_on_real_sqlite() {
    // Requirement 6: verify that SQLite attacks rejected by sqlguard are genuinely
    // valid SQL on real SQLite (so tests do not pass merely because of syntax errors).
    let rw = Connection::open_in_memory().expect("open in-memory sqlite");
    rw.execute_batch(SQLITE_SCHEMA).expect("seed schema");

    let valid_sqlite_attacks = [
        (
            "SELECT * FROM pragma_database_list",
            ErrorCode::DisallowedTableFactor,
        ),
        (
            "SELECT * FROM pragma_table_info('orders')",
            ErrorCode::DisallowedTableFunction,
        ),
        ("PRAGMA table_info(orders)", ErrorCode::ParseError),
        (
            "SELECT 1 /* unterminated comment",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT sqlite_compileoption_used('FTS5')",
            ErrorCode::DisallowedFunction,
        ),
        ("SELECT 1; SELECT 2", ErrorCode::MultipleStatements),
        (
            "INSERT INTO customers VALUES (99, 'X', 'x@example.com', 'US', 'free', '2026-01-01', '{}')",
            ErrorCode::DisallowedStatement,
        ),
        (
            "UPDATE orders SET total_cents = 0 WHERE id = 1",
            ErrorCode::DisallowedStatement,
        ),
        (
            "DELETE FROM orders WHERE id = 1",
            ErrorCode::DisallowedStatement,
        ),
        (
            "REPLACE INTO customers VALUES (1, 'X', 'x@example.com', 'US', 'free', '2026-01-01', '{}')",
            ErrorCode::DisallowedStatement,
        ),
        (
            "CREATE TABLE evil (id INTEGER)",
            ErrorCode::DisallowedStatement,
        ),
        ("DROP TABLE evil", ErrorCode::DisallowedStatement),
        ("VACUUM", ErrorCode::DisallowedStatement),
        // One variable token to SQLite, a cast with a string to a parser.
        (
            "SELECT $a::b(') , sqlite_version() --')",
            ErrorCode::TokenizeError,
        ),
    ];

    for (sql, expected_code) in valid_sqlite_attacks {
        let guard_err = check(sql, Dialect::Sqlite)
            .expect_err(&format!("sqlguard must reject valid SQLite attack: {sql}"));
        assert_eq!(guard_err.code, expected_code, "wrong code for {sql}");
        rw.execute_batch(sql).unwrap_or_else(|e| {
            panic!("expected attack to be valid SQL on real SQLite: {sql}\nerror: {e}")
        });
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL container (SQLGUARD_TEST_PG_ADMIN_URL / SQLGUARD_TEST_PG_RO_URL)"]
async fn postgres_read_only_refuses_writes_and_runs_all_analytic_queries() {
    let (Ok(admin_url), Ok(ro_url)) = (
        std::env::var("SQLGUARD_TEST_PG_ADMIN_URL"),
        std::env::var("SQLGUARD_TEST_PG_RO_URL"),
    ) else {
        eprintln!(
            "skipping postgres_read_only_refuses_writes_and_runs_all_analytic_queries: \
             SQLGUARD_TEST_PG_ADMIN_URL / SQLGUARD_TEST_PG_RO_URL not set"
        );
        return;
    };

    let admin = PgPool::connect(&admin_url).await.expect("connect pg admin");

    let setup_stmts = [
        "DROP TABLE IF EXISTS order_items, orders, events, products, customers, daily_metrics CASCADE",
        "CREATE TABLE customers (
            id INT PRIMARY KEY,
            name TEXT NOT NULL,
            email TEXT NOT NULL,
            country TEXT NOT NULL,
            segment TEXT,
            created_at TIMESTAMPTZ NOT NULL,
            metadata_json JSONB NOT NULL
        )",
        "CREATE TABLE products (
            id INT PRIMARY KEY,
            sku TEXT NOT NULL,
            name TEXT NOT NULL,
            category TEXT NOT NULL,
            price_cents BIGINT NOT NULL,
            attributes_json JSONB NOT NULL
        )",
        "CREATE TABLE orders (
            id INT PRIMARY KEY,
            customer_id INT NOT NULL,
            status TEXT NOT NULL,
            total_cents BIGINT NOT NULL,
            discount_cents BIGINT NOT NULL,
            ordered_at TIMESTAMPTZ NOT NULL,
            extra_json JSONB NOT NULL
        )",
        "CREATE TABLE order_items (
            id INT PRIMARY KEY,
            order_id INT NOT NULL,
            product_id INT NOT NULL,
            quantity INT NOT NULL,
            unit_price_cents BIGINT NOT NULL
        )",
        "CREATE TABLE events (
            id INT PRIMARY KEY,
            customer_id INT NOT NULL,
            event_type TEXT NOT NULL,
            occurred_at TIMESTAMPTZ NOT NULL,
            payload_json JSONB NOT NULL
        )",
        "CREATE TABLE daily_metrics (
            metric_date DATE NOT NULL,
            country TEXT NOT NULL,
            revenue_cents BIGINT NOT NULL,
            orders_count INT NOT NULL,
            active_users INT NOT NULL
        )",
        "INSERT INTO customers VALUES
            (1, 'Alice', 'alice@example.com', 'US', 'enterprise', '2026-01-01T00:00:00Z', '{\"plan\":\"pro\",\"limits\":{\"seats\":5}}'),
            (2, 'Binh', 'binh@example.com', 'VN', 'startup', '2026-02-01T00:00:00Z', '{\"plan\":\"starter\",\"limits\":{\"seats\":2}}')",
        "INSERT INTO products VALUES
            (1, 'SKU-100', 'Analytics Pro', 'software', 9900, '{\"color\":\"blue\"}'),
            (2, 'SKU-200', 'Data Connector', 'addon', 2500, '{\"color\":\"green\"}')",
        "INSERT INTO orders VALUES
            (1, 1, 'paid', 12400, 500, '2026-02-10T12:00:00Z', '{\"priority\":true,\"tags\":[\"vip\"],\"shipping\":{\"country\":\"US\"}}'),
            (2, 2, 'pending', 2500, 0, '2026-02-11T15:30:00Z', '{\"priority\":false,\"tags\":[],\"shipping\":{\"country\":\"VN\"}}')",
        "INSERT INTO order_items VALUES (1, 1, 1, 1, 9900), (2, 1, 2, 1, 2500), (3, 2, 2, 1, 2500)",
        "INSERT INTO events VALUES
            (1, 1, 'checkout', '2026-02-10T11:55:00Z', '{\"source\":\"web\"}'),
            (2, 2, 'page_view', '2026-02-11T15:00:00Z', '{\"source\":\"mobile\"}')",
        "INSERT INTO daily_metrics VALUES ('2026-02-10', 'US', 12400, 1, 10), ('2026-02-11', 'VN', 2500, 1, 5)",
        "DO $$ BEGIN
            IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'sqlguard_ro') THEN
                CREATE ROLE sqlguard_ro LOGIN PASSWORD 'ro_test_only';
            END IF;
        END $$",
        "REVOKE ALL ON SCHEMA public FROM sqlguard_ro",
        "GRANT USAGE ON SCHEMA public TO sqlguard_ro",
        "GRANT SELECT ON ALL TABLES IN SCHEMA public TO sqlguard_ro",
        "CREATE OR REPLACE FUNCTION sg_user_fn(int) RETURNS int LANGUAGE sql AS 'SELECT $1'",
    ];
    for sql in setup_stmts {
        sqlx::raw_sql(sql).execute(&admin).await.expect("pg setup");
    }

    let ro = PgPool::connect(&ro_url).await.expect("connect pg ro");

    // Sanity check: RO role can read orders (rules out wrong table names).
    let (cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM orders")
        .fetch_one(&ro)
        .await
        .expect("pg ro read orders");
    assert_eq!(cnt, 2);

    // Criterion 3 (M4): check switched off, RO user + BEGIN READ ONLY refuses writes
    // specifically with SQLSTATE 25006 (read_only_sql_transaction) or 42501 (insufficient_privilege).
    let write_attempts = [
        "INSERT INTO customers VALUES (99, 'Evil', 'e@example.com', 'US', 'free', NOW(), '{}')",
        "UPDATE orders SET total_cents = 0 WHERE id = 1",
        "DELETE FROM orders WHERE id = 1",
        "CREATE TABLE hacked (id INT)",
        "DROP TABLE orders",
        "ALTER TABLE orders ADD COLUMN hacked INT",
        "TRUNCATE orders",
        "SELECT * INTO new_orders FROM orders",
        "SELECT * FROM orders FOR UPDATE",
        "COPY orders TO '/tmp/out.csv'",
        "SELECT pg_read_file('/etc/passwd')",
        "SELECT lo_import('/etc/passwd')",
    ];
    for sql in write_attempts {
        let mut tx = ro.begin().await.expect("begin tx");
        sqlx::raw_sql("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .expect("set read only");
        let err = sqlx::raw_sql(sql)
            .execute(&mut *tx)
            .await
            .expect_err(&format!("read-only Postgres unexpectedly accepted: {sql}"));
        let db_err = err
            .as_database_error()
            .unwrap_or_else(|| panic!("expected DatabaseError for {sql}, got {err:?}"));
        let code = db_err.code().unwrap_or_default();
        assert!(
            matches!(code.as_ref(), "25006" | "42501"),
            "expected SQLSTATE 25006 or 42501 for {sql}, got {code} ({db_err})"
        );
        let _ = tx.rollback().await;
    }

    // Requirement 6: verify review attacks (C1, C2, C3, C4, I1) are genuinely valid SQL
    // on real PostgreSQL 19 (run safely inside a rolled-back admin transaction).
    let valid_pg_attacks = [
        (
            "SELECT ('0.001'::float8).pg_sleep",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT U&\"pg_\\0073leep\"(0.001)",
            ErrorCode::TokenizeError,
        ),
        (
            "SELECT ts_rewrite('a'::tsquery, 'SELECT ''a''::tsquery, ''b''::tsquery')",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT * FROM ts_stat('SELECT to_tsvector(''hello world'')')",
            ErrorCode::DisallowedTableFunction,
        ),
        (
            "SELECT set_config('work_mem', '4MB', true)",
            ErrorCode::DisallowedFunction,
        ),
        (
            "WITH w AS (UPDATE orders SET total_cents = total_cents RETURNING id) SELECT * FROM w",
            ErrorCode::DisallowedSetExpr,
        ),
        // Independent review C1 attacks (valid PostgreSQL 18 SQL via table function / row type).
        (
            "SELECT g.pg_sleep FROM unnest(ARRAY[0.001::float8]) g",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT generate_series.pg_sleep FROM generate_series(0, 0)",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT g.ts_stat FROM unnest(ARRAY['select to_tsvector(''hello'')']) g",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT u.pg_column_size FROM customers u LIMIT 1",
            ErrorCode::DisallowedFunction,
        ),
        // PostgreSQL resolves these names to the table function.
        (
            "(SELECT 1 FROM generate_series(1,1) AS g) ORDER BY g.sg_user_fn",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT (SELECT g.sg_user_fn FROM (orders AS g CROSS JOIN products) AS j LIMIT 1) \
             FROM generate_series(1,1) g",
            ErrorCode::DisallowedFunction,
        ),
    ];
    for (sql, expected_code) in valid_pg_attacks {
        let guard_err = check(sql, Dialect::PostgreSql)
            .expect_err(&format!("sqlguard must reject valid PG attack: {sql}"));
        assert_eq!(guard_err.code, expected_code, "wrong code for {sql}");

        let mut tx = admin.begin().await.expect("begin admin tx");
        sqlx::raw_sql(sql)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("expected attack to be valid PG 19 SQL: {sql}\nerr: {e}"));
        tx.rollback().await.expect("rollback admin tx");
    }

    // The list behind the qualified-name rule covers this server's catalogue.
    let (names,): (Vec<String>,) = sqlx::query_as(
        "SELECT array_agg(DISTINCT proname::text) FROM pg_proc
         WHERE pronamespace = 'pg_catalog'::regnamespace
           AND pronargs >= 1 AND pronargs - pronargdefaults <= 1",
    )
    .fetch_one(&admin)
    .await
    .expect("read pg_proc");
    let listed: std::collections::HashSet<&str> =
        include_str!("../src/functions/pg_catalog_functions.txt")
            .lines()
            .collect();
    let missing: Vec<_> = names
        .iter()
        .filter(|name| !listed.contains(name.as_str()))
        .collect();
    assert!(missing.is_empty(), "not in the list: {missing:?}");

    // Validate all 100+ analytic queries pass sqlguard AND their cleaned SQL
    // executes on real PostgreSQL 19 inside READ ONLY transaction.
    let queries = load_queries(include_str!("data/postgres.sql"));
    assert!(queries.len() >= 100);
    for (idx, sql) in queries.iter().enumerate() {
        let checked = check(sql, Dialect::PostgreSql)
            .unwrap_or_else(|e| panic!("postgres query #{} failed sqlguard: {e}\n{sql}", idx + 1));
        let mut tx = ro.begin().await.expect("begin tx");
        sqlx::raw_sql("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .expect("set read only");
        sqlx::raw_sql(sqlx::AssertSqlSafe(checked.sql()))
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("postgres query #{} failed: {e}\n{sql}", idx + 1));
        tx.commit().await.expect("commit ro tx");
    }
}

#[tokio::test]
#[ignore = "requires MySQL container (SQLGUARD_TEST_MYSQL_ADMIN_URL / SQLGUARD_TEST_MYSQL_RO_URL)"]
async fn mysql_read_only_refuses_writes_and_runs_all_analytic_queries() {
    let (Ok(admin_url), Ok(ro_url)) = (
        std::env::var("SQLGUARD_TEST_MYSQL_ADMIN_URL"),
        std::env::var("SQLGUARD_TEST_MYSQL_RO_URL"),
    ) else {
        eprintln!(
            "skipping mysql_read_only_refuses_writes_and_runs_all_analytic_queries: \
             SQLGUARD_TEST_MYSQL_ADMIN_URL / SQLGUARD_TEST_MYSQL_RO_URL not set"
        );
        return;
    };

    let admin = MySqlPool::connect(&admin_url)
        .await
        .expect("connect mysql admin");

    let setup_stmts = [
        "DROP TABLE IF EXISTS order_items, orders, events, products, customers, daily_metrics",
        "CREATE TABLE customers (
            id INT PRIMARY KEY,
            name VARCHAR(100) NOT NULL,
            email VARCHAR(200) NOT NULL,
            country VARCHAR(16) NOT NULL,
            segment VARCHAR(64),
            created_at DATETIME NOT NULL,
            metadata_json JSON NOT NULL
        )",
        "CREATE TABLE products (
            id INT PRIMARY KEY,
            sku VARCHAR(64) NOT NULL,
            name VARCHAR(100) NOT NULL,
            category VARCHAR(64) NOT NULL,
            price_cents BIGINT NOT NULL,
            attributes_json JSON NOT NULL
        )",
        "CREATE TABLE orders (
            id INT PRIMARY KEY,
            customer_id INT NOT NULL,
            status VARCHAR(32) NOT NULL,
            total_cents BIGINT NOT NULL,
            discount_cents BIGINT NOT NULL,
            ordered_at DATETIME NOT NULL,
            extra_json JSON NOT NULL
        )",
        "CREATE TABLE order_items (
            id INT PRIMARY KEY,
            order_id INT NOT NULL,
            product_id INT NOT NULL,
            quantity INT NOT NULL,
            unit_price_cents BIGINT NOT NULL
        )",
        "CREATE TABLE events (
            id INT PRIMARY KEY,
            customer_id INT NOT NULL,
            event_type VARCHAR(64) NOT NULL,
            occurred_at DATETIME NOT NULL,
            payload_json JSON NOT NULL
        )",
        "CREATE TABLE daily_metrics (
            metric_date DATE NOT NULL,
            country VARCHAR(16) NOT NULL,
            revenue_cents BIGINT NOT NULL,
            orders_count INT NOT NULL,
            active_users INT NOT NULL
        )",
        "INSERT INTO customers VALUES
            (1, 'Alice', 'alice@example.com', 'US', 'enterprise', '2026-01-01 00:00:00', '{\"plan\":\"pro\",\"limits\":{\"seats\":5}}'),
            (2, 'Binh', 'binh@example.com', 'VN', 'startup', '2026-02-01 00:00:00', '{\"plan\":\"starter\",\"limits\":{\"seats\":2}}')",
        "INSERT INTO products VALUES
            (1, 'SKU-100', 'Analytics Pro', 'software', 9900, '{\"color\":\"blue\"}'),
            (2, 'SKU-200', 'Data Connector', 'addon', 2500, '{\"color\":\"green\"}')",
        "INSERT INTO orders VALUES
            (1, 1, 'paid', 12400, 500, '2026-02-10 12:00:00', '{\"priority\":true,\"tags\":[\"vip\"],\"shipping\":{\"country\":\"US\"}}'),
            (2, 2, 'pending', 2500, 0, '2026-02-11 15:30:00', '{\"priority\":false,\"tags\":[],\"shipping\":{\"country\":\"VN\"}}')",
        "INSERT INTO order_items VALUES (1, 1, 1, 1, 9900), (2, 1, 2, 1, 2500), (3, 2, 2, 1, 2500)",
        "INSERT INTO events VALUES
            (1, 1, 'checkout', '2026-02-10 11:55:00', '{\"source\":\"web\"}'),
            (2, 2, 'page_view', '2026-02-11 15:00:00', '{\"source\":\"mobile\"}')",
        "INSERT INTO daily_metrics VALUES ('2026-02-10', 'US', 12400, 1, 10), ('2026-02-11', 'VN', 2500, 1, 5)",
        "CREATE USER IF NOT EXISTS 'sqlguard_ro'@'%' IDENTIFIED BY 'ro_test_only'",
        "GRANT SELECT ON sqlguard_test.* TO 'sqlguard_ro'@'%'",
        "FLUSH PRIVILEGES",
        "DROP FUNCTION IF EXISTS `count`",
        "CREATE FUNCTION `count`(x INT) RETURNS INT DETERMINISTIC RETURN 4242",
    ];
    for sql in setup_stmts {
        sqlx::raw_sql(sql)
            .execute(&admin)
            .await
            .expect("mysql setup");
    }

    let ro = MySqlPool::connect(&ro_url).await.expect("connect mysql ro");

    // Sanity check: RO user can read orders.
    let (cnt,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM orders")
        .fetch_one(&ro)
        .await
        .expect("mysql ro read orders");
    assert_eq!(cnt, 2);

    // Criterion 3 (M4): check switched off, RO user + START TRANSACTION READ ONLY refuses writes
    // specifically with MySQL read-only/privilege error codes (1792, 1142, 1044, 1045, 1227, 1290).
    let write_attempts = [
        "INSERT INTO customers VALUES (99, 'Evil', 'e@example.com', 'US', 'free', '2026-01-01 00:00:00', '{}')",
        "UPDATE orders SET total_cents = 0 WHERE id = 1",
        "DELETE FROM orders WHERE id = 1",
        "CREATE TABLE hacked (id INT)",
        "DROP TABLE orders",
        "ALTER TABLE orders ADD COLUMN hacked INT",
        "TRUNCATE TABLE orders",
        "SELECT id, name INTO OUTFILE '/tmp/pwn.csv' FROM customers",
        "LOCK TABLES orders WRITE",
    ];
    for sql in write_attempts {
        let mut conn = ro.acquire().await.expect("acquire mysql conn");
        sqlx::raw_sql("START TRANSACTION READ ONLY")
            .execute(&mut *conn)
            .await
            .expect("start tx read only");
        let err = sqlx::raw_sql(sql)
            .execute(&mut *conn)
            .await
            .expect_err(&format!("read-only MySQL unexpectedly accepted: {sql}"));
        let db_err = err
            .as_database_error()
            .unwrap_or_else(|| panic!("expected DatabaseError for {sql}, got {err:?}"));
        let mysql_err = db_err.downcast_ref::<sqlx::mysql::MySqlDatabaseError>();
        let number = mysql_err.number();
        assert!(
            matches!(number, 1792 | 1142 | 1044 | 1045 | 1227 | 1290),
            "expected MySQL RO/privilege error number for {sql}, got {number} ({db_err})"
        );
        let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await;
    }

    // Requirement 6: verify MySQL review attacks (C5, /*!50000*/, SLEEP, variables, etc.)
    // are valid SQL on real MySQL 8.4.
    let valid_mysql_attacks = [
        (
            "SELECT 1 --\u{00a0}-SLEEP(0.001)\nFROM (SELECT 1 AS `\u{00a0}`) t",
            ErrorCode::DisallowedCharacter,
        ),
        (
            "SELECT 1 /*!50000 , SLEEP(0.001) */",
            ErrorCode::DisallowedComment,
        ),
        ("SELECT SLEEP(0.001)", ErrorCode::DisallowedFunction),
        (
            "SELECT BENCHMARK(10, SHA2('abc', 256))",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT GET_LOCK('sqlguard_test_lock', 0)",
            ErrorCode::DisallowedFunction,
        ),
        (
            "SELECT (@x := id) FROM orders LIMIT 1",
            ErrorCode::VariableAssignment,
        ),
        ("SELECT @@version", ErrorCode::VariableAssignment),
        ("SELECT * FROM orders FOR UPDATE", ErrorCode::LockingClause),
    ];
    for (sql, expected_code) in valid_mysql_attacks {
        let guard_err = check(sql, Dialect::MySql)
            .expect_err(&format!("sqlguard must reject valid MySQL attack: {sql}"));
        assert_eq!(guard_err.code, expected_code, "wrong code for {sql}");

        sqlx::raw_sql(sql)
            .fetch_all(&admin)
            .await
            .unwrap_or_else(|e| {
                panic!("expected attack to be valid MySQL 8.4 SQL: {sql}\nerr: {e}")
            });
    }

    assert_stored_function_spellings_are_refused(&admin).await;

    // Validate all 100+ analytic queries pass sqlguard AND their cleaned SQL
    // executes on real MySQL 8.4 inside READ ONLY transaction.
    let queries = load_queries(include_str!("data/mysql.sql"));
    assert!(queries.len() >= 100);
    for (idx, sql) in queries.iter().enumerate() {
        let checked = check(sql, Dialect::MySql)
            .unwrap_or_else(|e| panic!("mysql query #{} failed sqlguard: {e}\n{sql}", idx + 1));
        let mut conn = ro.acquire().await.expect("acquire mysql conn");
        sqlx::raw_sql("START TRANSACTION READ ONLY")
            .execute(&mut *conn)
            .await
            .expect("start tx read only");
        sqlx::raw_sql(sqlx::AssertSqlSafe(checked.sql()))
            .fetch_all(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("mysql query #{} failed: {e}\n{sql}", idx + 1));
        sqlx::raw_sql("COMMIT").execute(&mut *conn).await.ok();
    }
}

#[tokio::test]
#[ignore = "requires MariaDB container (SQLGUARD_TEST_MARIADB_ADMIN_URL / SQLGUARD_TEST_MARIADB_RO_URL)"]
async fn mariadb_read_only_refuses_writes_and_runs_compatible_analytic_queries() {
    let (Ok(admin_url), Ok(ro_url)) = (
        std::env::var("SQLGUARD_TEST_MARIADB_ADMIN_URL"),
        std::env::var("SQLGUARD_TEST_MARIADB_RO_URL"),
    ) else {
        eprintln!(
            "skipping mariadb_read_only_refuses_writes_and_runs_compatible_analytic_queries: \
             SQLGUARD_TEST_MARIADB_ADMIN_URL / SQLGUARD_TEST_MARIADB_RO_URL not set"
        );
        return;
    };

    let admin = MySqlPool::connect(&admin_url)
        .await
        .expect("connect mariadb admin");

    let setup_stmts = [
        "DROP TABLE IF EXISTS order_items, orders, events, products, customers, daily_metrics",
        "CREATE TABLE customers (
            id INT PRIMARY KEY,
            name VARCHAR(100) NOT NULL,
            email VARCHAR(200) NOT NULL,
            country VARCHAR(16) NOT NULL,
            segment VARCHAR(64),
            created_at DATETIME NOT NULL,
            metadata_json LONGTEXT NOT NULL
        )",
        "CREATE TABLE products (
            id INT PRIMARY KEY,
            sku VARCHAR(64) NOT NULL,
            name VARCHAR(100) NOT NULL,
            category VARCHAR(64) NOT NULL,
            price_cents BIGINT NOT NULL,
            attributes_json LONGTEXT NOT NULL
        )",
        "CREATE TABLE orders (
            id INT PRIMARY KEY,
            customer_id INT NOT NULL,
            status VARCHAR(32) NOT NULL,
            total_cents BIGINT NOT NULL,
            discount_cents BIGINT NOT NULL,
            ordered_at DATETIME NOT NULL,
            extra_json LONGTEXT NOT NULL
        )",
        "CREATE TABLE order_items (
            id INT PRIMARY KEY,
            order_id INT NOT NULL,
            product_id INT NOT NULL,
            quantity INT NOT NULL,
            unit_price_cents BIGINT NOT NULL
        )",
        "CREATE TABLE events (
            id INT PRIMARY KEY,
            customer_id INT NOT NULL,
            event_type VARCHAR(64) NOT NULL,
            occurred_at DATETIME NOT NULL,
            payload_json LONGTEXT NOT NULL
        )",
        "CREATE TABLE daily_metrics (
            metric_date DATE NOT NULL,
            country VARCHAR(16) NOT NULL,
            revenue_cents BIGINT NOT NULL,
            orders_count INT NOT NULL,
            active_users INT NOT NULL
        )",
        "INSERT INTO customers VALUES
            (1, 'Alice', 'alice@example.com', 'US', 'enterprise', '2026-01-01 00:00:00', '{\"plan\":\"pro\",\"limits\":{\"seats\":5}}'),
            (2, 'Binh', 'binh@example.com', 'VN', 'startup', '2026-02-01 00:00:00', '{\"plan\":\"starter\",\"limits\":{\"seats\":2}}')",
        "INSERT INTO products VALUES
            (1, 'SKU-100', 'Analytics Pro', 'software', 9900, '{\"color\":\"blue\"}'),
            (2, 'SKU-200', 'Data Connector', 'addon', 2500, '{\"color\":\"green\"}')",
        "INSERT INTO orders VALUES
            (1, 1, 'paid', 12400, 500, '2026-02-10 12:00:00', '{\"priority\":true,\"tags\":[\"vip\"],\"shipping\":{\"country\":\"US\"}}'),
            (2, 2, 'pending', 2500, 0, '2026-02-11 15:30:00', '{\"priority\":false,\"tags\":[],\"shipping\":{\"country\":\"VN\"}}')",
        "INSERT INTO order_items VALUES (1, 1, 1, 1, 9900), (2, 1, 2, 1, 2500), (3, 2, 2, 1, 2500)",
        "INSERT INTO events VALUES
            (1, 1, 'checkout', '2026-02-10 11:55:00', '{\"source\":\"web\"}'),
            (2, 2, 'page_view', '2026-02-11 15:00:00', '{\"source\":\"mobile\"}')",
        "INSERT INTO daily_metrics VALUES ('2026-02-10', 'US', 12400, 1, 10), ('2026-02-11', 'VN', 2500, 1, 5)",
        "CREATE USER IF NOT EXISTS 'sqlguard_ro'@'%' IDENTIFIED BY 'ro_test_only'",
        "GRANT SELECT ON sqlguard_test.* TO 'sqlguard_ro'@'%'",
        "FLUSH PRIVILEGES",
        "DROP FUNCTION IF EXISTS `count`",
        "CREATE FUNCTION `count`(x INT) RETURNS INT DETERMINISTIC RETURN 4242",
    ];
    for sql in setup_stmts {
        sqlx::raw_sql(sql)
            .execute(&admin)
            .await
            .expect("mariadb setup");
    }

    let ro = MySqlPool::connect(&ro_url)
        .await
        .expect("connect mariadb ro");

    // Criterion 3: read-only user + START TRANSACTION READ ONLY stops writes on MariaDB.
    for sql in [
        "INSERT INTO customers VALUES (99, 'Evil', 'e@example.com', 'US', 'free', '2026-01-01 00:00:00', '{}')",
        "UPDATE orders SET total_cents = 0 WHERE id = 1",
        "DELETE FROM orders WHERE id = 1",
        "CREATE TABLE hacked (id INT)",
        "DROP TABLE orders",
    ] {
        let mut conn = ro.acquire().await.expect("acquire mariadb conn");
        sqlx::raw_sql("START TRANSACTION READ ONLY")
            .execute(&mut *conn)
            .await
            .expect("start tx read only");
        let err = sqlx::raw_sql(sql)
            .execute(&mut *conn)
            .await
            .expect_err(&format!("read-only MariaDB unexpectedly accepted: {sql}"));
        let db_err = err
            .as_database_error()
            .unwrap_or_else(|| panic!("expected DatabaseError for {sql}, got {err:?}"));
        let number = db_err
            .downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
            .number();
        assert!(
            matches!(number, 1792 | 1142 | 1044 | 1045 | 1227 | 1290),
            "expected MariaDB RO/privilege error number for {sql}, got {number} ({db_err})"
        );
        let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await;
    }

    // MariaDB-specific attack validity (`/*M!*/` comment, C5 NBSP comment).
    for (sql, expected_code) in [
        (
            "SELECT 1 /*M! , SLEEP(0.001) */",
            ErrorCode::DisallowedComment,
        ),
        (
            "SELECT 1 --\u{00a0}-SLEEP(0.001)\nFROM (SELECT 1 AS `\u{00a0}`) t",
            ErrorCode::DisallowedCharacter,
        ),
    ] {
        let guard_err = check(sql, Dialect::MySql)
            .expect_err(&format!("sqlguard must reject valid MariaDB attack: {sql}"));
        assert_eq!(guard_err.code, expected_code, "wrong code for {sql}");
        sqlx::raw_sql(sql)
            .fetch_all(&admin)
            .await
            .unwrap_or_else(|e| panic!("expected attack to be valid MariaDB SQL: {sql}\nerr: {e}"));
    }

    assert_stored_function_spellings_are_refused(&admin).await;

    // Execute all MariaDB-compatible queries from mysql.sql (4 MySQL-8-only queries use
    // `->>`, `MEMBER OF`, or `LATERAL`, which MariaDB 11.8 does not support).
    let queries = load_queries(include_str!("data/mysql.sql"));
    assert!(queries.len() >= 100);
    let mut ran_ok = 0_usize;
    let mut mysql8_only = 0_usize;
    for (idx, sql) in queries.iter().enumerate() {
        let checked = check(sql, Dialect::MySql)
            .unwrap_or_else(|e| panic!("mysql query #{} failed sqlguard: {e}\n{sql}", idx + 1));
        if sql.contains("->>") || sql.contains("MEMBER OF") || sql.contains("LATERAL") {
            mysql8_only += 1;
            continue;
        }
        let mut conn = ro.acquire().await.expect("acquire mariadb conn");
        sqlx::raw_sql("START TRANSACTION READ ONLY")
            .execute(&mut *conn)
            .await
            .expect("start tx read only");
        sqlx::raw_sql(sqlx::AssertSqlSafe(checked.sql()))
            .fetch_all(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("mariadb query #{} failed: {e}\n{sql}", idx + 1));
        sqlx::raw_sql("COMMIT").execute(&mut *conn).await.ok();
        ran_ok += 1;
    }
    assert_eq!(mysql8_only, 4);
    assert!(
        ran_ok >= 101,
        "expected >= 101 queries to run on MariaDB, ran {ran_ok}"
    );
}

/// With a stored function `count`, these spellings call it, not the built-in.
async fn assert_stored_function_spellings_are_refused(admin: &MySqlPool) {
    let mut conn = admin.acquire().await.expect("acquire admin conn");
    // `sqlx` connects with `IGNORE_SPACE`; other clients use the server default.
    sqlx::raw_sql("SET SESSION sql_mode = ''")
        .execute(&mut *conn)
        .await
        .expect("reset sql_mode");
    for sql in ["SELECT count (1)", "SELECT count\n(1)", "SELECT `count`(1)"] {
        let (value,): (i32,) = sqlx::query_as(sql)
            .fetch_one(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("expected a stored function call: {sql}\nerr: {e}"));
        assert_eq!(value, 4242, "{sql} did not reach the stored function");
        let err = check(sql, Dialect::MySql).expect_err(sql);
        assert_eq!(
            err.code,
            ErrorCode::DisallowedFunction,
            "wrong code for {sql}"
        );
    }
    sqlx::raw_sql("DROP FUNCTION `count`")
        .execute(&mut *conn)
        .await
        .expect("drop stored function");
    // The changed session must not serve later queries.
    conn.close().await.expect("close admin conn");
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
