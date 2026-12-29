//! Real engines read a placeholder exactly where `check_with_params` put it,
//! and nowhere else: each query returns the values that were bound.
//!
//! SQLite runs unconditionally. The others are `#[ignore]` by default and use
//! `SQLGUARD_TEST_PG_ADMIN_URL`, `SQLGUARD_TEST_MYSQL_ADMIN_URL` and
//! `SQLGUARD_TEST_MARIADB_ADMIN_URL`, as `readonly_db.rs` does.

mod support;

use data2dash_sqlguard::{CheckedQuery, Dialect, check_with_params};
use rusqlite::{Connection, params_from_iter};
use sqlx::{AssertSqlSafe, MySqlPool, PgPool, Row};

const HOSTILE: &[&str] = &[
    "x' OR '1'='1",
    "\"",
    "`",
    "\\",
    "\\'",
    "'; DROP TABLE t; --",
    "$1",
    ":other",
    "?",
    "/*",
    "Nguyễn Thị Ánh",
];

/// SQL, the values by name, and the first column of each row.
type Case = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

fn prepare<'a>(
    sql: &str,
    dialect: Dialect,
    values: &[(&str, &'a str)],
) -> (CheckedQuery, Vec<&'a str>) {
    let query = check_with_params(sql, dialect).unwrap_or_else(|e| panic!("{sql}\n{e}"));
    let bound = query
        .placeholders()
        .iter()
        .map(|name| values.iter().find(|(key, _)| key == name).unwrap().1)
        .collect();
    (query, bound)
}

const SQLITE_CASES: &[Case] = &[
    ("SELECT ':v' || :v -- :v", &[("v", "a")], &[":va"]),
    (
        "SELECT [a:x] || `b?` || \"c$d\" || :v FROM (SELECT 'p' AS [a:x], 'q' AS `b?`, 'r' AS \"c$d\")",
        &[("v", "s")],
        &["pqrs"],
    ),
    ("SELECT :a || :b || :a", &[("a", "1"), ("b", "2")], &["121"]),
    (
        "SELECT '{\"k\":\"w\"}' ->> :k /* :k */",
        &[("k", "k")],
        &["w"],
    ),
    (
        "SELECT v FROM (SELECT 'w' AS v) WHERE v=:v and:v<>''",
        &[("v", "w")],
        &["w"],
    ),
];

fn sqlite_rows(connection: &Connection, sql: &str, values: &[(&str, &str)]) -> Vec<String> {
    let (query, bound) = prepare(sql, Dialect::Sqlite, values);
    let mut statement = connection.prepare(query.checked().sql()).unwrap();
    assert_eq!(statement.parameter_count(), bound.len(), "{sql}");
    statement
        .query_map(params_from_iter(bound), |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn sqlite_binds_each_value_where_its_name_stood() {
    let connection = Connection::open_in_memory().unwrap();
    for &value in HOSTILE {
        assert_eq!(
            sqlite_rows(&connection, "SELECT :v", &[("v", value)]),
            [value]
        );
    }
    for &(sql, values, rows) in SQLITE_CASES {
        assert_eq!(sqlite_rows(&connection, sql, values), rows, "{sql}");
    }
}

/// SQLite itself counts the parameters of every sign that passes the guard.
#[test]
fn sqlite_finds_no_parameter_in_an_operator() {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch("CREATE TABLE t(a, b)").unwrap();
    for sign in &support::signs() {
        for sql in [
            format!("SELECT a {sign} b FROM t"),
            format!("SELECT a{sign}b FROM t"),
            format!("SELECT :p, a {sign}1 FROM t"),
        ] {
            let Ok(query) = check_with_params(&sql, Dialect::Sqlite) else {
                continue;
            };
            if let Ok(statement) = connection.prepare(query.checked().sql()) {
                let expected = query.placeholders().len();
                assert_eq!(statement.parameter_count(), expected, "{sql}");
            }
        }
    }
}

const POSTGRES_CASES: &[Case] = &[
    ("SELECT ':v' || :v -- :v", &[("v", "a")], &[":va"]),
    (
        "SELECT $q$:v ?$q$ || E'\\' :v ' || /* /* :v */ */ :v::text",
        &[("v", "a")],
        &[":v ?' :v a"],
    ),
    (
        "SELECT \"a:x\" || :a || :b || :a FROM (SELECT '0' AS \"a:x\") t",
        &[("a", "1"), ("b", "2")],
        &["0121"],
    ),
    // Slices mean the same with the space after the colon.
    (
        "SELECT array_to_string(a[lo:hi], '') || array_to_string(a[2:], '') \
         FROM (SELECT ARRAY['p','q','r'] AS a, 1 AS lo, 2 AS hi) t",
        &[],
        &["pqqr"],
    ),
    (
        "SELECT array_to_string(a[(:from)::int:3], '') || array_to_string(a[1: :to::int], '') \
         || a[(:from)::int] FROM (SELECT ARRAY['p','q','r'] AS a) t",
        &[("from", "2"), ("to", "1")],
        &["qrpq"],
    ),
    (
        "SELECT d->>:k || (d ? :k)::text || (d ?| ARRAY[(:k)])::text \
         FROM (SELECT '{\"k\":\"w\"}'::jsonb AS d) t WHERE d @> :j::jsonb",
        &[("k", "k"), ("j", "{}")],
        &["wtruetrue"],
    ),
    (
        "SELECT JSON_OBJECT('k':n)::text || JSON_OBJECT('j': :v)::text FROM (SELECT 'w' AS n) t",
        &[("v", "u")],
        &["{\"k\" : \"w\"}{\"j\" : \"u\"}"],
    ),
    (
        "SELECT v FROM (VALUES ('w'), ('z')) t(v) WHERE v = ANY(ARRAY[(:v), 'y']) and:v<>''",
        &[("v", "w")],
        &["w"],
    ),
    (
        "SELECT g.lexeme FROM unnest(to_tsvector('simple', :doc)) g ORDER BY 1",
        &[("doc", "b a")],
        &["a", "b"],
    ),
    (
        "SELECT g::text FROM generate_series(1, :n::int) g LIMIT :max::bigint",
        &[("n", "5"), ("max", "2")],
        &["1", "2"],
    ),
];

async fn postgres_rows(pool: &PgPool, sql: &str, values: &[(&str, &str)]) -> Vec<String> {
    let (query, bound) = prepare(sql, Dialect::PostgreSql, values);
    let mut statement = sqlx::query(AssertSqlSafe(query.checked().sql().to_string()));
    for value in bound {
        statement = statement.bind(value.to_string());
    }
    statement
        .fetch_all(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}\n{e}"))
        .iter()
        .map(|row| row.get(0))
        .collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL container (SQLGUARD_TEST_PG_ADMIN_URL)"]
async fn postgres_binds_each_value_where_its_name_stood() {
    let Ok(url) = std::env::var("SQLGUARD_TEST_PG_ADMIN_URL") else {
        eprintln!("skipping: SQLGUARD_TEST_PG_ADMIN_URL not set");
        return;
    };
    let pool = PgPool::connect(&url).await.expect("connect postgres");
    for &value in HOSTILE {
        assert_eq!(
            postgres_rows(&pool, "SELECT :v::text", &[("v", value)]).await,
            [value]
        );
    }
    for &(sql, values, rows) in POSTGRES_CASES {
        assert_eq!(postgres_rows(&pool, sql, values).await, rows, "{sql}");
    }
}

const MYSQL_CASES: &[Case] = &[
    (
        "SELECT CONCAT(':v', \":v\", :v) -- :v",
        &[("v", "a")],
        &[":v:va"],
    ),
    (
        "SELECT CONCAT(`a:x`, :a, :b, :a) FROM (SELECT '0' AS `a:x`) AS t # :v",
        &[("a", "1"), ("b", "2")],
        &["0121"],
    ),
    (
        "SELECT JSON_UNQUOTE(JSON_EXTRACT('{\"k\":\"w\"}', :path))",
        &[("path", "$.k")],
        &["w"],
    ),
    (
        "SELECT CONCAT(DATE_ADD(DATE '2026-01-01', INTERVAL 1 + 1 DAY), ' ', \
         DATE '2026-01-01' + INTERVAL :n DAY)",
        &[("n", "3")],
        &["2026-01-03 2026-01-04"],
    ),
    (
        "SELECT v FROM (SELECT 'w' AS v) AS t WHERE v=:v and:v<>'' LIMIT 5",
        &[("v", "w")],
        &["w"],
    ),
];

async fn mysql_rows(pool: &MySqlPool, sql: &str, values: &[(&str, &str)]) -> Vec<String> {
    let (query, bound) = prepare(sql, Dialect::MySql, values);
    let mut statement = sqlx::query(AssertSqlSafe(query.checked().sql().to_string()));
    for value in bound {
        statement = statement.bind(value.to_string());
    }
    statement
        .fetch_all(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}\n{e}"))
        .iter()
        .map(|row| {
            let bytes: Vec<u8> = row.try_get_unchecked(0).unwrap();
            String::from_utf8(bytes).unwrap()
        })
        .collect()
}

async fn run_mysql(variable: &str) {
    let Ok(url) = std::env::var(variable) else {
        eprintln!("skipping: {variable} not set");
        return;
    };
    let pool = MySqlPool::connect(&url).await.expect("connect mysql");
    for &value in HOSTILE {
        assert_eq!(
            mysql_rows(&pool, "SELECT CONCAT(:v)", &[("v", value)]).await,
            [value]
        );
    }
    for &(sql, values, rows) in MYSQL_CASES {
        assert_eq!(mysql_rows(&pool, sql, values).await, rows, "{sql}");
    }
}

#[tokio::test]
#[ignore = "requires MySQL container (SQLGUARD_TEST_MYSQL_ADMIN_URL)"]
async fn mysql_binds_each_value_where_its_name_stood() {
    run_mysql("SQLGUARD_TEST_MYSQL_ADMIN_URL").await;
}

#[tokio::test]
#[ignore = "requires MariaDB container (SQLGUARD_TEST_MARIADB_ADMIN_URL)"]
async fn mariadb_binds_each_value_where_its_name_stood() {
    run_mysql("SQLGUARD_TEST_MARIADB_ADMIN_URL").await;
}
