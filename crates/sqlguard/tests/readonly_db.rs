//! Integration tests for Criterion 3 (with `sqlguard::check` switched off, the
//! database user and read-only transaction still refuse every write) and real
//! database validation of the analytic query suites.
//!
//! SQLite tests run unconditionally using an isolated temporary database file.
//! PostgreSQL and MySQL tests are `#[ignore]` by default and run against real
//! containers when `SQLGUARD_TEST_PG_ADMIN_URL` / `SQLGUARD_TEST_PG_RO_URL` and
//! `SQLGUARD_TEST_MYSQL_ADMIN_URL` / `SQLGUARD_TEST_MYSQL_RO_URL` are set.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};
use sqlx::{MySqlPool, PgPool};

fn load_queries(raw: &'static str) -> Vec<&'static str> {
    raw.split("-- ===")
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .collect()
}

fn temp_sqlite_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "data2dash_sqlguard_test_{}_{}.sqlite3",
        std::process::id(),
        nanos
    ))
}

#[test]
fn sqlite_read_only_refuses_writes_and_runs_all_analytic_queries() {
    let db_path = temp_sqlite_path();
    let _cleanup = TempFileGuard(db_path.clone());

    {
        let rw = Connection::open(&db_path).expect("open rw sqlite");
        rw.execute_batch(
            "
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
            ",
        )
        .expect("seed sqlite schema");
    }

    let ro = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open ro sqlite");
    ro.execute_batch("PRAGMA query_only = ON;")
        .expect("enable query_only");

    // Criterion 3: check switched off, read-only SQLite still refuses every write.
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
        let res = ro.execute_batch(sql);
        assert!(
            res.is_err(),
            "read-only SQLite unexpectedly accepted write: {sql}"
        );
    }

    // Validate all 100+ analytic queries execute cleanly on real SQLite.
    let queries = load_queries(include_str!("data/sqlite.sql"));
    assert!(queries.len() >= 100);
    for (idx, sql) in queries.iter().enumerate() {
        let mut stmt = ro
            .prepare(sql)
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

#[tokio::test]
#[ignore = "requires PostgreSQL container (SQLGUARD_TEST_PG_ADMIN_URL / SQLGUARD_TEST_PG_RO_URL)"]
async fn postgres_read_only_refuses_writes_and_runs_all_analytic_queries() {
    let admin_url = std::env::var("SQLGUARD_TEST_PG_ADMIN_URL")
        .expect("SQLGUARD_TEST_PG_ADMIN_URL must be set");
    let ro_url =
        std::env::var("SQLGUARD_TEST_PG_RO_URL").expect("SQLGUARD_TEST_PG_RO_URL must be set");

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
    ];
    for sql in setup_stmts {
        sqlx::raw_sql(sql).execute(&admin).await.expect("pg setup");
    }

    let ro = PgPool::connect(&ro_url).await.expect("connect pg ro");

    // Criterion 3: check switched off, RO user + BEGIN READ ONLY refuses writes & dangerous calls.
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
        "SELECT pg_terminate_backend(pg_backend_pid())",
    ];
    for sql in write_attempts {
        let mut tx = ro.begin().await.expect("begin tx");
        sqlx::raw_sql("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .expect("set read only");
        let res = sqlx::raw_sql(sql).execute(&mut *tx).await;
        assert!(
            res.is_err(),
            "read-only Postgres unexpectedly accepted: {sql}"
        );
        let _ = tx.rollback().await;
    }

    // Validate all 100+ analytic queries on real PostgreSQL 18 inside READ ONLY transaction.
    let queries = load_queries(include_str!("data/postgres.sql"));
    assert!(queries.len() >= 100);
    for (idx, sql) in queries.iter().enumerate() {
        let mut tx = ro.begin().await.expect("begin tx");
        sqlx::raw_sql("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .expect("set read only");
        sqlx::raw_sql(*sql)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("postgres query #{} failed: {e}\n{sql}", idx + 1));
        tx.commit().await.expect("commit ro tx");
    }
}

#[tokio::test]
#[ignore = "requires MySQL container (SQLGUARD_TEST_MYSQL_ADMIN_URL / SQLGUARD_TEST_MYSQL_RO_URL)"]
async fn mysql_read_only_refuses_writes_and_runs_all_analytic_queries() {
    let admin_url = std::env::var("SQLGUARD_TEST_MYSQL_ADMIN_URL")
        .expect("SQLGUARD_TEST_MYSQL_ADMIN_URL must be set");
    let ro_url = std::env::var("SQLGUARD_TEST_MYSQL_RO_URL")
        .expect("SQLGUARD_TEST_MYSQL_RO_URL must be set");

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
    ];
    for sql in setup_stmts {
        sqlx::raw_sql(sql)
            .execute(&admin)
            .await
            .expect("mysql setup");
    }

    let ro = MySqlPool::connect(&ro_url).await.expect("connect mysql ro");

    // Criterion 3: check switched off, RO user + START TRANSACTION READ ONLY refuses writes.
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
        let res = sqlx::raw_sql(sql).execute(&mut *conn).await;
        assert!(res.is_err(), "read-only MySQL unexpectedly accepted: {sql}");
        let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await;
    }

    // Validate all 100+ analytic queries on real MySQL inside READ ONLY transaction.
    let queries = load_queries(include_str!("data/mysql.sql"));
    assert!(queries.len() >= 100);
    for (idx, sql) in queries.iter().enumerate() {
        let mut conn = ro.acquire().await.expect("acquire mysql conn");
        sqlx::raw_sql("START TRANSACTION READ ONLY")
            .execute(&mut *conn)
            .await
            .expect("start tx read only");
        sqlx::raw_sql(*sql)
            .fetch_all(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("mysql query #{} failed: {e}\n{sql}", idx + 1));
        sqlx::raw_sql("COMMIT").execute(&mut *conn).await.ok();
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
