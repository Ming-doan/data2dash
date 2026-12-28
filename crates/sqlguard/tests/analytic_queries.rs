use data2dash_sqlguard::{Dialect, check};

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
        if let Err(err) = check(sql, dialect) {
            panic!(
                "query #{} in {:?} failed sqlguard check: {err}\nSQL:\n{sql}",
                idx + 1,
                dialect
            );
        }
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
