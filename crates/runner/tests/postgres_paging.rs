//! The pages of the preview of PostgreSQL: which columns can be sorted, and what a page reads.

mod paging_support;

use std::time::{Duration, Instant};

use data2dash_protocol::{preview::SORT_NOT_ALLOWED, sources::ConnectorErrorCode};
use data2dash_runner::connectors::{
    Connector, ConnectorContext, ConnectorError, PageCursor, PreviewPage, PreviewRequest,
    SecretMap, SortDirection, SortSpec, TableRef, postgres::PostgresConnector,
};
use paging_support::{Catalog, Container, assert_refused_cursor, assert_same_rows, forged, walk};
use serde_json::{Value, json};
use tokio_postgres::NoTls;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PASSWORD: &str = "only-for-this-test";
/// Rows of the table of the late pages. A quarter has no `mark`, and many share each value.
const LATE_ROWS: i64 = 40_000;
/// Where a late page is read: in the middle, and where the values meet the rows without one.
const LATE_STOPS: [usize; 4] = [9_950, 20_000, 29_950, 39_800];
/// The most rows that a page of 100 may read, far below a walk from the start. Near the end of a
/// small table PostgreSQL takes the primary key and reads a few hundred rows, as that costs it
/// less.
const READ_FOR_A_PAGE: u64 = 1_200;
const LATE_CASES: [(&str, SortDirection); 4] = [
    ("grp", SortDirection::Asc),
    ("grp", SortDirection::Desc),
    ("mark", SortDirection::Asc),
    ("mark", SortDirection::Desc),
];

struct Postgres {
    _container: Container,
    admin: tokio_postgres::Client,
    config: Value,
    secrets: SecretMap,
}

impl Postgres {
    async fn start(image: &str) -> Self {
        let container = Container::start(
            image,
            5432,
            &[
                &format!("POSTGRES_PASSWORD={PASSWORD}"),
                "POSTGRES_DB=analytics",
            ],
        );
        let address = format!(
            "host=127.0.0.1 port={} user=postgres password={PASSWORD} dbname=analytics",
            container.port
        );
        let deadline = Instant::now() + Duration::from_secs(90);
        let admin = loop {
            if let Ok((client, connection)) = tokio_postgres::connect(&address, NoTls).await {
                tokio::spawn(connection);
                if client.simple_query("SELECT 1").await.is_ok() {
                    break client;
                }
            }
            assert!(Instant::now() < deadline, "{image} did not become ready");
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        let config = json!({
            "host": "127.0.0.1",
            "port": container.port,
            "database": "analytics",
            "username": "postgres",
            "tls_mode": "disable",
        });
        Self {
            _container: container,
            admin,
            config,
            secrets: SecretMap::from_pairs([("password", PASSWORD)]),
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

    async fn run(&self, sql: &str) {
        self.admin.batch_execute(sql).await.unwrap();
    }

    async fn catalog(&self) -> Catalog {
        let mut catalog = Catalog::default();
        PostgresConnector::new()
            .discover(&self.context(), &mut catalog)
            .await
            .unwrap();
        catalog
    }

    /// A page as the browser gets it.
    async fn browse(&self, request: &PreviewRequest) -> Result<PreviewPage, ConnectorError> {
        PostgresConnector::new()
            .browse_page(&self.context(), request)
            .await
    }

    /// Whether the planner has to sort all rows for this query, also when it may not scan a table.
    async fn sorts_all(&self, sql: &str) -> bool {
        self.run("SET enable_seqscan = off; SET enable_bitmapscan = off")
            .await;
        let row = self
            .admin
            .query_one(&format!("EXPLAIN (FORMAT JSON) {sql}"), &[])
            .await
            .unwrap();
        fn has_sort(node: &Value) -> bool {
            match node {
                Value::Object(map) => {
                    map.get("Node Type") == Some(&json!("Sort")) || map.values().any(has_sort)
                }
                Value::Array(items) => items.iter().any(has_sort),
                _ => false,
            }
        }
        has_sort(&row.get::<_, Value>(0))
    }
}

fn request(table: &str, sort: Option<(&str, SortDirection)>) -> PreviewRequest {
    PreviewRequest {
        table: TableRef {
            database_name: "analytics".to_owned(),
            schema_name: "public".to_owned(),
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

async fn verify_sortable_columns(image: &str) {
    let pg = Postgres::start(image).await;
    pg.run(
        "CREATE TABLE sorts (
             id int PRIMARY KEY, single int, lead_col int, second int, partly int, hashed int,
             ranged int, lowered text, other_order text, pattern text, downward int,
             nulls_first int, tag varchar(40), alone int UNIQUE, plain int, twice int
         );
         INSERT INTO sorts SELECT n, n, n, n, n, n, n, md5(n::text), md5(n::text), md5(n::text),
             n, n, md5(n::text), n, n, n % 2 FROM generate_series(1, 20000) n;
         CREATE INDEX single_index ON sorts (single);
         CREATE INDEX ON sorts (lead_col, second);
         CREATE INDEX ON sorts (partly) WHERE partly > 100;
         CREATE INDEX ON sorts USING hash (hashed);
         CREATE INDEX ON sorts USING brin (ranged);
         CREATE INDEX ON sorts (lower(lowered));
         CREATE INDEX ON sorts (other_order COLLATE \"C\");
         CREATE INDEX ON sorts (pattern text_pattern_ops);
         CREATE INDEX ON sorts (downward DESC);
         CREATE INDEX ON sorts (nulls_first NULLS FIRST);
         CREATE INDEX ON sorts (tag);
         ANALYZE sorts;
         CREATE TABLE parted (id int PRIMARY KEY, k int) PARTITION BY RANGE (id);
         CREATE TABLE parted_1 PARTITION OF parted FOR VALUES FROM (0) TO (1000);
         CREATE INDEX ON parted (k);
         CREATE TABLE base (id int PRIMARY KEY);
         CREATE TABLE child () INHERITS (base);",
    )
    .await;
    // The index of a failed concurrent build stays, and is not valid.
    pg.admin
        .batch_execute("CREATE UNIQUE INDEX CONCURRENTLY ON sorts (twice)")
        .await
        .unwrap_err();

    let catalog = pg.catalog().await;
    let sortable = ["id", "single", "lead_col", "downward", "tag", "alone"];
    assert_eq!(catalog.sortable("sorts"), sortable);
    assert_eq!(catalog.sortable("parted"), ["id", "k"]);
    assert_eq!(catalog.sortable("base"), [""; 0]);

    for column in &catalog
        .tables
        .iter()
        .find(|t| t.name == "sorts")
        .unwrap()
        .columns
    {
        let name = column.name.as_str();
        let expected = sortable.contains(&name);
        let sql = format!("SELECT * FROM sorts ORDER BY {name}, id LIMIT 101");
        assert_eq!(pg.sorts_all(&sql).await, !expected, "the planner: {name}");
        let page = pg
            .browse(&request("sorts", Some((name, SortDirection::Asc))))
            .await;
        assert_eq!(refused(page), !expected, "the runner: {name}");
    }
    assert!(refused(
        pg.browse(&request("base", Some(("id", SortDirection::Asc))))
            .await
    ));

    // The catalog still offers the column. The runner looks again.
    pg.run("DROP INDEX single_index").await;
    assert!(refused(
        pg.browse(&request("sorts", Some(("single", SortDirection::Asc))))
            .await
    ));
    assert!(!refused(pg.browse(&request("sorts", None)).await));
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn only_a_column_that_an_index_orders_is_sorted_on_postgres_14() {
    verify_sortable_columns("postgres:14-alpine").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn only_a_column_that_an_index_orders_is_sorted_on_postgres_19() {
    verify_sortable_columns("postgres:19-alpine").await;
}

impl Postgres {
    /// Rows of `late` that all queries so far have read.
    async fn rows_read(&self) -> u64 {
        // A connection reports what it read when it closes, which takes a moment.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let row = self
            .admin
            .query_one(
                "SELECT seq_tup_read + COALESCE(idx_tup_fetch, 0) FROM pg_stat_user_tables
                 WHERE relname = 'late'",
                &[],
            )
            .await
            .unwrap();
        u64::try_from(row.get::<_, i64>(0)).unwrap()
    }
}

async fn verify_late_pages(image: &str) {
    let db = Postgres::start(image).await;
    db.run(&format!(
        "CREATE TABLE late (id INT PRIMARY KEY, grp INT NOT NULL, mark INT)
             WITH (autovacuum_enabled = false);
         INSERT INTO late
             SELECT n, n % 8, CASE WHEN n % 4 <> 0 THEN n % 101 END
             FROM generate_series(1, {LATE_ROWS}) n;
         CREATE INDEX ON late (grp, id);
         CREATE INDEX ON late (mark, id);"
    ))
    .await;
    db.run("VACUUM ANALYZE late").await;

    for (column, direction) in LATE_CASES {
        let case = format!("{column} {direction:?}");
        let mut request = request("late", Some((column, direction)));
        request.page_size = 1000;
        let connector = PostgresConnector::new();
        let (ids, cursors) = walk(&connector, &db.context(), &request, &LATE_STOPS).await;
        let way = if direction == SortDirection::Asc {
            "ASC"
        } else {
            "DESC"
        };
        let expected: Vec<i64> = db
            .admin
            .query(
                &format!("SELECT id::int8 FROM late ORDER BY {column} {way}, id {way}"),
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        for (stop, cursor) in LATE_STOPS.iter().zip(cursors) {
            request.page_size = 100;
            request.cursor = Some(cursor);
            let before = db.rows_read().await;
            let page = db.browse(&request).await.unwrap();
            let read = db.rows_read().await - before;
            assert_eq!(page.rows.len(), 100);
            println!("{image} {case} after {stop}: {read} rows read");
            assert!(
                read <= READ_FOR_A_PAGE,
                "{case}: the page after {stop} rows read {read} rows"
            );
        }
        assert_same_rows(&ids, &expected, &case);
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_late_sorted_page_reads_about_what_it_returns_on_postgres_14() {
    verify_late_pages("postgres:14").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_late_sorted_page_reads_about_what_it_returns_on_postgres_19() {
    verify_late_pages("postgres:19").await;
}

async fn verify_forged_cursors(image: &str) {
    let db = Postgres::start(image).await;
    db.run(
        "CREATE TABLE typed (id INT PRIMARY KEY, score FLOAT8 NOT NULL, day DATE);
         INSERT INTO typed VALUES (1, 'NaN', '2020-01-02'), (2, '-Infinity', 'infinity'),
             (3, 1e300, NULL), (4, 0, NULL);
         CREATE INDEX ON typed (score);
         CREATE INDEX ON typed (day);",
    )
    .await;
    let connector = PostgresConnector::new();
    let text = |value: &str| json!({ "text": value });
    for (column, wrong) in [("score", "high"), ("day", "tomorrow-ish")] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut request = request("typed", Some((column, direction)));
            request.page_size = 1;
            let (ids, _) = walk(&connector, &db.context(), &request, &[]).await;
            assert_eq!(ids.len(), 4, "{column} {direction:?}");
        }
        let mut request = request("typed", Some((column, SortDirection::Asc)));
        request.page_size = 1;
        let (_, cursors) = walk(&connector, &db.context(), &request, &[1]).await;
        let real = &cursors[0];
        let mut values = vec![
            (0, text(wrong)),
            (0, json!({ "int": 1 })),
            (1, json!("null")),
            (1, text("not_a_number")),
        ];
        if column == "score" {
            values.push((0, json!("null")));
        }
        for (index, value) in values {
            let cursor = forged(real, index, &value);
            assert_refused_cursor(&connector, &db.context(), &request, cursor).await;
        }
        for offset in [0, 2] {
            let cursor = PageCursor::Offset(offset);
            assert_refused_cursor(&connector, &db.context(), &request, cursor).await;
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_cursor_that_no_page_made_is_refused_on_postgres_14() {
    verify_forged_cursors("postgres:14").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn a_cursor_that_no_page_made_is_refused_on_postgres_19() {
    verify_forged_cursors("postgres:19").await;
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn the_time_limit_ends_a_slow_page_of_a_large_group_in_the_database() {
    let mut pg = Postgres::start("postgres:19-alpine").await;
    // Each row that the reader reads takes half a second, so a page of the group takes too long.
    pg.run(&format!(
        "CREATE TABLE slow (id int PRIMARY KEY, grp int);
         INSERT INTO slow SELECT n, NULL FROM generate_series(1, 5000) n;
         CREATE INDEX ON slow (grp);
         ANALYZE slow;
         CREATE ROLE reader LOGIN PASSWORD '{PASSWORD}';
         GRANT SELECT ON slow TO reader;
         ALTER TABLE slow ENABLE ROW LEVEL SECURITY;
         CREATE POLICY slowly ON slow USING (pg_sleep(0.5) IS NOT NULL);"
    ))
    .await;
    pg.config["username"] = json!("reader");

    let error = pg
        .browse(&request("slow", Some(("grp", SortDirection::Asc))))
        .await
        .unwrap_err();

    assert_eq!(error.code, ConnectorErrorCode::QueryTimeout, "{error}");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let running: i64 = pg
            .admin
            .query_one(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE usename = 'reader' AND state = 'active'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if running == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the query runs on in the database"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
