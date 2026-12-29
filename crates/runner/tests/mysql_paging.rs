//! The pages of the preview of MySQL and MariaDB: which columns can be sorted, and what a page
//! reads.

mod paging_support;

use std::time::{Duration, Instant};

use data2dash_protocol::preview::SORT_NOT_ALLOWED;
use data2dash_runner::connectors::{
    Connector, ConnectorContext, ConnectorError, PageCursor, PreviewPage, PreviewRequest,
    SecretMap, SortDirection, SortSpec, TableRef, mysql::MysqlConnector,
};
use mysql_async::{Conn, OptsBuilder, Row, prelude::Queryable};
use paging_support::{Catalog, Container, assert_refused_cursor, assert_same_rows, forged, walk};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PASSWORD: &str = "only-for-this-test";
/// Rows of the table of the late pages. A quarter has no `mark`, and many share each value.
const LATE_ROWS: i64 = 40_000;
/// Where a late page is read: in the middle, and where the values meet the rows without one.
const LATE_STOPS: [usize; 4] = [9_950, 20_000, 29_950, 39_800];
/// The most rows that a page of 100 may read, far below a walk from the start. Near the end of a
/// small table MariaDB takes the primary key and reads a few hundred rows, as that costs it less.
const READ_FOR_A_PAGE: u64 = 1_200;
const LATE_CASES: [(&str, SortDirection); 4] = [
    ("grp", SortDirection::Asc),
    ("grp", SortDirection::Desc),
    ("mark", SortDirection::Asc),
    ("mark", SortDirection::Desc),
];

struct Mysql {
    _container: Container,
    admin: Conn,
    config: Value,
    secrets: SecretMap,
    mariadb: bool,
}

impl Mysql {
    async fn start(image: &str) -> Self {
        let container = Container::start(
            image,
            3306,
            &[
                &format!("MYSQL_ROOT_PASSWORD={PASSWORD}"),
                "MYSQL_DATABASE=analytics",
            ],
        );
        let options = OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(container.port)
            .user(Some("root"))
            .pass(Some(PASSWORD))
            .db_name(Some("analytics"))
            .prefer_socket(false);
        let deadline = Instant::now() + Duration::from_secs(150);
        let admin = loop {
            if let Ok(mut conn) = Conn::new(options.clone()).await
                && conn.query_drop("SELECT 1").await.is_ok()
            {
                break conn;
            }
            assert!(Instant::now() < deadline, "{image} did not become ready");
            tokio::time::sleep(Duration::from_millis(400)).await;
        };
        let config = json!({
            "host": "127.0.0.1",
            "port": container.port,
            "database": "analytics",
            "username": "root",
            "tls_mode": "disable",
        });
        Self {
            _container: container,
            admin,
            config,
            secrets: SecretMap::from_pairs([("password", PASSWORD)]),
            mariadb: image.contains("mariadb"),
        }
    }

    fn context(&self) -> ConnectorContext<'_> {
        ConnectorContext {
            project_id: Uuid::now_v7(),
            source_id: None,
            config: &self.config,
            secrets: &self.secrets,
            project_dir: None,
            cancel: CancellationToken::new(),
        }
    }

    async fn run(&mut self, statements: &[&str]) {
        for statement in statements {
            self.admin.query_drop(*statement).await.unwrap();
        }
    }

    async fn catalog(&self) -> Catalog {
        let mut catalog = Catalog::default();
        MysqlConnector::new()
            .discover(&self.context(), &mut catalog)
            .await
            .unwrap();
        catalog
    }

    /// A page as the browser gets it.
    async fn browse(&self, request: &PreviewRequest) -> Result<PreviewPage, ConnectorError> {
        MysqlConnector::new()
            .browse_page(&self.context(), request)
            .await
    }

    /// Whether the server has to sort the rows for this query.
    async fn sorts_all(&mut self, sql: &str) -> bool {
        let rows: Vec<Row> = self.admin.query(format!("EXPLAIN {sql}")).await.unwrap();
        rows.iter().any(|row| {
            row.get::<Option<String>, _>("Extra")
                .flatten()
                .is_some_and(|extra| extra.contains("filesort"))
        })
    }
}

fn request(table: &str, sort: Option<(&str, SortDirection)>) -> PreviewRequest {
    PreviewRequest {
        table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: String::new(),
            name: table.to_owned(),
        },
        page_size: 100,
        cursor: None,
        sort: sort
            .map(|(column, direction)| SortSpec {
                column: column.to_owned(),
                direction,
            })
            .into_iter()
            .collect(),
    }
}

fn refused(result: Result<PreviewPage, ConnectorError>) -> bool {
    match result {
        Ok(_) => false,
        Err(error) => {
            assert_eq!(error.hint_key.as_deref(), Some(SORT_NOT_ALLOWED), "{error}");
            true
        }
    }
}

/// Ten thousand numbers, from 1.
const NUMBERS: &str = "WITH d AS (SELECT 0 d UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL
    SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7
    UNION ALL SELECT 8 UNION ALL SELECT 9),
    r AS (SELECT a.d * 1000 + b.d * 100 + c.d * 10 + e.d + 1 AS n FROM d a, d b, d c, d e)";

async fn verify_sortable_columns(image: &str) {
    let mut db = Mysql::start(image).await;
    let fill = format!(
        "INSERT INTO sorts {NUMBERS}
         SELECT n, n, n, n, n, MD5(n), MD5(n), n, n, MD5(n), n, n, n FROM r"
    );
    db.run(&[
        "CREATE TABLE sorts (
             id INT PRIMARY KEY, single INT, lead_col INT, second INT, follow INT,
             prefixed VARCHAR(100), whole VARCHAR(100), downward INT, hidden INT, words TEXT,
             alone INT UNIQUE, code INT NOT NULL UNIQUE, plain INT,
             INDEX single_index (single), INDEX (lead_col, second), INDEX (follow, id),
             INDEX (prefixed(10)), INDEX (whole), INDEX (downward DESC), INDEX hidden_index (hidden),
             FULLTEXT (words)
         )",
        &fill,
        "CREATE TABLE loose (v INT, INDEX (v))",
        "ANALYZE TABLE sorts",
    ])
    .await;
    let hide = if db.mariadb { "IGNORED" } else { "INVISIBLE" };
    db.run(&[&format!(
        "ALTER TABLE sorts ALTER INDEX hidden_index {hide}"
    )])
    .await;

    let catalog = db.catalog().await;
    // An index on two columns gives the order only when the second one is the key. MariaDB does
    // not plan with the key at the end of a unique index, which a column with NULLs needs.
    let mut sortable = vec!["id", "single", "follow", "whole", "alone", "code"];
    if db.mariadb {
        sortable.retain(|name| *name != "alone");
    }
    assert_eq!(catalog.sortable("sorts"), sortable);
    // Without a key, rows with equal values have no order that an index holds.
    assert_eq!(catalog.sortable("loose"), [""; 0]);

    for column in &catalog
        .tables
        .iter()
        .find(|t| t.name == "sorts")
        .unwrap()
        .columns
    {
        let name = column.name.as_str();
        let expected = sortable.contains(&name);
        // `words` can only have an index of whole words.
        // No two rows are equal in `code`, so its order needs no key.
        let ties = if name == "code" { "" } else { ", id" };
        let sql = format!("SELECT * FROM sorts ORDER BY {name}{ties} LIMIT 101");
        assert_eq!(db.sorts_all(&sql).await, !expected, "the planner: {name}");
        let page = db
            .browse(&request("sorts", Some((name, SortDirection::Asc))))
            .await;
        assert_eq!(refused(page), !expected, "the runner: {name}");
    }
    assert!(refused(
        db.browse(&request("loose", Some(("v", SortDirection::Asc))))
            .await
    ));

    // The catalog still offers the column. The runner looks again.
    db.run(&["DROP INDEX single_index ON sorts"]).await;
    assert!(refused(
        db.browse(&request("sorts", Some(("single", SortDirection::Asc))))
            .await
    ));
    assert!(!refused(db.browse(&request("sorts", None)).await));
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn only_a_column_that_an_index_orders_is_sorted_on_mysql() {
    verify_sortable_columns("mysql:8.0").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn only_a_column_that_an_index_orders_is_sorted_on_mariadb() {
    verify_sortable_columns("mariadb:12.3").await;
}

impl Mysql {
    /// The page, and the rows of the table that the server examined for it, from its log of slow
    /// queries.
    async fn browse_and_count(&mut self, request: &PreviewRequest) -> (PreviewPage, u64) {
        self.run(&["TRUNCATE mysql.slow_log"]).await;
        let page = self.browse(request).await.unwrap();
        let (queries, read): (u64, u64) = self
            .admin
            .query_first(
                "SELECT COUNT(*), CAST(COALESCE(SUM(rows_examined), 0) AS UNSIGNED)
                 FROM mysql.slow_log
                 WHERE CONVERT(sql_text USING utf8mb4) LIKE '%`late` AS t%'",
            )
            .await
            .unwrap()
            .unwrap();
        assert!(queries > 0, "the query of the page is in the log");
        (page, read)
    }
}

async fn verify_late_pages(image: &str) {
    let mut db = Mysql::start(image).await;
    let fill = format!(
        "INSERT INTO late {NUMBERS}, s AS (SELECT 0 s UNION ALL SELECT 1 UNION ALL SELECT 2
             UNION ALL SELECT 3)
         SELECT n + s * 10000, (n + s * 10000) % 8,
             IF((n + s * 10000) % 4 <> 0, (n + s * 10000) % 101, NULL)
         FROM r, s"
    );
    db.run(&[
        "CREATE TABLE late (id INT PRIMARY KEY, grp INT NOT NULL, mark INT,
             INDEX (grp), INDEX (mark))",
        &fill,
        "ANALYZE TABLE late",
        // New connections, as each page opens one, log every query.
        "SET GLOBAL log_output = 'TABLE'",
        "SET GLOBAL slow_query_log = 1",
        "SET GLOBAL long_query_time = 0",
    ])
    .await;
    let count: Option<i64> = db
        .admin
        .query_first("SELECT COUNT(*) FROM late")
        .await
        .unwrap();
    assert_eq!(count, Some(LATE_ROWS));

    for (column, direction) in LATE_CASES {
        let case = format!("{column} {direction:?}");
        let mut request = request("late", Some((column, direction)));
        request.page_size = 1000;
        let connector = MysqlConnector::new();
        let (ids, cursors) = walk(&connector, &db.context(), &request, &LATE_STOPS).await;
        let way = if direction == SortDirection::Asc {
            "ASC"
        } else {
            "DESC"
        };
        let expected: Vec<i64> = db
            .admin
            .query(format!(
                "SELECT id FROM late ORDER BY {column} {way}, id {way}"
            ))
            .await
            .unwrap();
        for (stop, cursor) in LATE_STOPS.iter().zip(cursors) {
            request.page_size = 100;
            request.cursor = Some(cursor);
            let (page, read) = db.browse_and_count(&request).await;
            assert_eq!(page.rows.len(), 100);
            println!("{image} {case} after {stop}: {read} rows examined");
            assert!(
                read <= READ_FOR_A_PAGE,
                "{case}: the page after {stop} rows examined {read} rows"
            );
        }
        assert_same_rows(&ids, &expected, &case);
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_late_sorted_page_reads_about_what_it_returns_on_mysql() {
    verify_late_pages("mysql:8.0").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_late_sorted_page_reads_about_what_it_returns_on_mariadb() {
    verify_late_pages("mariadb:12.3").await;
}

/// Every kind of value that a marker holds, and values that no page puts there.
async fn verify_forged_cursors(image: &str) {
    let mut db = Mysql::start(image).await;
    db.run(&[
        // A date of zeros is a value that an old database holds.
        "SET SESSION sql_mode = ''",
        "CREATE TABLE typed (
             id BIGINT UNSIGNED PRIMARY KEY, score DOUBLE, price DECIMAL(10, 2), day DATE,
             moment DATETIME(6), span TIME, name VARCHAR(50),
             INDEX (score), INDEX (price), INDEX (day), INDEX (moment), INDEX (span), INDEX (name)
         )",
        "INSERT INTO typed VALUES
             (1, -1.5, -2.50, '2020-01-02', '2020-01-02 03:04:05.000006', '-838:59:59', 'a'),
             (2, 0, 0, '0000-00-00', '0000-00-00 00:00:00', '00:00:00', ''),
             (3, 1e300, 12345678.91, '9999-12-31', '9999-12-31 23:59:59', '838:59:59', 'ž'),
             (18446744073709551615, NULL, NULL, NULL, NULL, NULL, NULL)",
    ])
    .await;
    let connector = MysqlConnector::new();
    let columns = ["score", "price", "day", "moment", "span", "name"];
    for column in columns {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut request = request("typed", Some((column, direction)));
            request.page_size = 1;
            let (ids, _) = walk(&connector, &db.context(), &request, &[]).await;
            assert_eq!(ids.len(), 4, "{column} {direction:?}");
        }
    }

    let text = |value: &str| json!({ "text": value });
    // "abc" as bytes.
    let bytes = json!({ "bytes": "YWJj" });
    let cases = [
        (
            "score",
            vec![
                json!({ "real": "NaN" }),
                json!({ "real": "inf" }),
                text("1"),
                bytes.clone(),
            ],
        ),
        (
            "price",
            vec![bytes.clone(), text("1.00"), json!({ "int": 1 })],
        ),
        (
            "day",
            vec![
                text("tomorrow"),
                text("2020-01-02 00:00:00"),
                json!({ "int": 1 }),
            ],
        ),
        ("moment", vec![text("2020-01-02"), bytes.clone()]),
        ("span", vec![text("noon"), json!({ "int": 1 })]),
        ("name", vec![json!({ "int": 1 }), text("a")]),
    ];
    for (column, values) in cases {
        let mut request = request("typed", Some((column, SortDirection::Asc)));
        request.page_size = 2;
        let (_, cursors) = walk(&connector, &db.context(), &request, &[2]).await;
        let real = &cursors[0];
        for value in values {
            let cursor = forged(real, 0, &value);
            assert_refused_cursor(&connector, &db.context(), &request, cursor).await;
        }
        // The key: never NULL, and a number.
        for value in [json!("null"), text("not_a_number"), bytes.clone()] {
            let cursor = forged(real, 1, &value);
            assert_refused_cursor(&connector, &db.context(), &request, cursor).await;
        }
        // A table with a key is not paged by offset.
        for offset in [0, 2] {
            let cursor = PageCursor::Offset(offset);
            assert_refused_cursor(&connector, &db.context(), &request, cursor).await;
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_cursor_that_no_page_made_is_refused_on_mysql() {
    verify_forged_cursors("mysql:8.0").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_cursor_that_no_page_made_is_refused_on_mariadb() {
    verify_forged_cursors("mariadb:12.3").await;
}
