use data2dash_sqlguard::{Dialect, ErrorCode, check};

fn load_queries(raw: &str) -> Vec<&str> {
    raw.split("-- ===")
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .collect()
}

fn assert_all_accepted(dialect: Dialect, raw: &str) {
    let queries = load_queries(raw);
    assert!(
        queries.len() >= 100,
        "expected at least 100 analytic queries for {:?}, got {}",
        dialect,
        queries.len()
    );
    for (idx, sql) in queries.iter().enumerate() {
        let checked = check(sql, dialect).unwrap_or_else(|err| {
            panic!(
                "query #{} in {:?} failed sqlguard check: {err}\nSQL:\n{sql}",
                idx + 1,
                dialect
            )
        });
        assert_eq!(checked.dialect(), dialect);
        assert!(
            !checked.sql().trim().is_empty(),
            "cleaned SQL should not be empty for query #{}",
            idx + 1
        );
        // Cleaned text must be idempotent under `check`.
        let rechecked = check(checked.sql(), dialect).unwrap_or_else(|err| {
            panic!(
                "cleaned SQL for query #{} in {:?} failed re-check: {err}\nCleaned:\n{}",
                idx + 1,
                dialect,
                checked.sql()
            )
        });
        assert_eq!(rechecked, checked);
    }
}

#[test]
fn accepts_100_plus_postgres_analytic_queries() {
    assert_all_accepted(Dialect::PostgreSql, include_str!("data/postgres.sql"));
}

#[test]
fn accepts_100_plus_mysql_analytic_queries() {
    assert_all_accepted(Dialect::MySql, include_str!("data/mysql.sql"));
}

#[test]
fn accepts_100_plus_sqlite_analytic_queries() {
    assert_all_accepted(Dialect::Sqlite, include_str!("data/sqlite.sql"));
}

#[test]
fn accepts_100_plus_duckdb_analytic_queries() {
    assert_all_accepted(Dialect::DuckDb, include_str!("data/duckdb.sql"));
}

#[test]
fn accepts_postgres_like_any_and_ilike_any() {
    let q1 = "SELECT id, name FROM customers WHERE name LIKE ANY (ARRAY['A%', 'B%'])";
    let c1 = check(q1, Dialect::PostgreSql).expect("LIKE ANY should be accepted in PostgreSQL");
    assert_eq!(c1.tables(), &["customers"]);

    let q2 = "SELECT id, name FROM customers WHERE email ILIKE ANY (ARRAY['%@example.com'])";
    check(q2, Dialect::PostgreSql).expect("ILIKE ANY should be accepted in PostgreSQL");
}

#[test]
fn accepts_commented_queries_strips_comments_and_preserves_error_positions() {
    // Line comment, CRLF line comment, and block comment in all dialects.
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
    ] {
        let sql = "-- leading comment\nSELECT /* inline café */ id\r\n-- crlf comment\r\nFROM orders /* multi\nline */ WHERE id > 0";
        let checked = check(sql, dialect).unwrap_or_else(|e| panic!("{dialect:?}: {e}"));
        assert!(!checked.sql().contains("--"));
        assert!(!checked.sql().contains("/*"));
        assert!(!checked.sql().contains("*/"));
        assert_eq!(checked.sql().chars().count(), sql.chars().count());
        assert_eq!(
            checked.sql().lines().count(),
            sql.lines().count(),
            "line count must match for {dialect:?}"
        );

        // Verify error line & column AFTER single-line and multi-line comments
        // (including multi-byte UTF-8 characters inside comments).
        let bad_after_block = "SELECT /* café 日本語 */\n  /* line2 */ unknown_fn(1)\nFROM orders";
        let err = check(bad_after_block, dialect).unwrap_err();
        assert_eq!(err.code, ErrorCode::DisallowedFunction);
        assert_eq!(err.line, 2, "dialect {dialect:?}: {err}");
        assert_eq!(err.column, 15, "dialect {dialect:?}: {err}");
        assert!(
            err.detail.contains("unknown_fn"),
            "error must name rejected function: {}",
            err.detail
        );

        let bad_after_line =
            "-- header comment with café\r\nSELECT id\r\nFROM orders\r\nWHERE unknown_fn(1) = 1";
        let err2 = check(bad_after_line, dialect).unwrap_err();
        assert_eq!(err2.code, ErrorCode::DisallowedFunction);
        assert_eq!(err2.line, 4, "dialect {dialect:?}: {err2}");
        assert_eq!(err2.column, 7, "dialect {dialect:?}: {err2}");
    }

    // MySQL `#` comments.
    let mysql_hash = "# mysql comment\nSELECT id # inline hash\nFROM orders";
    let c_mysql = check(mysql_hash, Dialect::MySql).expect("MySQL # comment accepted");
    assert!(!c_mysql.sql().contains('#'));
    assert_eq!(c_mysql.sql().chars().count(), mysql_hash.chars().count());

    let mysql_err = check(
        "# first line\nSELECT bad_func(1) FROM orders",
        Dialect::MySql,
    )
    .unwrap_err();
    assert_eq!(mysql_err.code, ErrorCode::DisallowedFunction);
    assert_eq!(mysql_err.line, 2);
    assert_eq!(mysql_err.column, 8);

    // Nested block comments in PostgreSQL and DuckDB.
    for dialect in [Dialect::PostgreSql, Dialect::DuckDb] {
        let nested = "SELECT /* outer /* inner */ still comment */ id FROM orders";
        let c = check(nested, dialect).unwrap_or_else(|e| panic!("{dialect:?}: {e}"));
        assert!(!c.sql().contains("/*"));
        assert!(!c.sql().contains("*/"));
        assert_eq!(c.sql().chars().count(), nested.chars().count());

        let nested_bad = "SELECT /* outer /* inner */\nstill */ unknown_fn(1)";
        let err = check(nested_bad, dialect).unwrap_err();
        assert_eq!(err.code, ErrorCode::DisallowedFunction);
        assert_eq!(err.line, 2);
        assert_eq!(err.column, 10);
    }

    // Valid dollar-quoted strings in PostgreSQL and DuckDB.
    for dialect in [Dialect::PostgreSql, Dialect::DuckDb] {
        let dq = "SELECT $$hello /* not a comment */ -- also literal$$, $tag$world$tag$";
        let c = check(dq, dialect).unwrap_or_else(|e| panic!("{dialect:?}: {e}"));
        assert!(c.sql().contains("/* not a comment */"));
    }

    // PostgreSQL pg_catalog allow-listed function and E'...' escaped string.
    check(
        "SELECT pg_catalog.lower(E'hello\\nworld')",
        Dialect::PostgreSql,
    )
    .expect("pg_catalog allow-listed function and E'...' accepted in PostgreSQL");

    // DuckDB plain struct field access and allow-listed dot method chaining.
    check("SELECT ({'a': 1}).a", Dialect::DuckDb).expect("plain struct field access in DuckDB");
    check("SELECT ('hello').upper()", Dialect::DuckDb)
        .expect("allow-listed method chaining in DuckDB");

    // Quoted non-ASCII identifiers and non-ASCII string literals are allowed.
    check(
        "SELECT \"tên\" FROM \"đơn_hàng\" WHERE \"tên\" = 'Hà Nội'",
        Dialect::PostgreSql,
    )
    .expect("quoted non-ASCII identifiers accepted in PostgreSQL");
    check(
        "SELECT `tên` FROM `đơn_hàng` WHERE `tên` = 'Hà Nội'",
        Dialect::MySql,
    )
    .expect("backtick non-ASCII identifiers accepted in MySQL");
}
