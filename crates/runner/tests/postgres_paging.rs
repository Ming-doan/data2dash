//! The pages of the preview of PostgreSQL: which columns can be sorted, and what a page reads.

mod paging_support;

use std::time::{Duration, Instant};

use data2dash_protocol::preview::SORT_NOT_ALLOWED;
use data2dash_runner::connectors::{
    Connector, ConnectorContext, ConnectorError, PreviewPage, PreviewRequest, SecretMap,
    SortDirection, SortSpec, TableRef, postgres::PostgresConnector,
};
use paging_support::{Catalog, Container};
use serde_json::{Value, json};
use tokio_postgres::NoTls;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PASSWORD: &str = "only-for-this-test";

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
