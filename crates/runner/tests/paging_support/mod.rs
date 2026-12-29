//! A database in a container with a hard limit of memory, and helpers of the tests of the pages.

use std::process::Command;

use data2dash_protocol::sources::{ConnectorErrorCode, DiscoveredTable};
use data2dash_runner::connectors::{
    CellValue, Connector, ConnectorContext, ConnectorError, DiscoverSink, PageCursor,
    PreviewRequest,
};
use futures_util::future::BoxFuture;

pub struct Container {
    name: String,
    pub port: u16,
}

impl Container {
    /// Starts `image` with at most 1 GB of memory on a free port of this machine, or on the port
    /// in `D2D_TEST_DB_PORT`.
    pub fn start(image: &str, database_port: u16, env: &[&str]) -> Self {
        let wanted = std::env::var("D2D_TEST_DB_PORT").unwrap_or_default();
        let name = format!("d2d-paging-{}", uuid::Uuid::now_v7().simple());
        let publish = format!("127.0.0.1:{wanted}:{database_port}");
        let mut args = vec![
            "run",
            "--detach",
            "--rm",
            "--memory=1g",
            "--memory-swap=1g",
            "--name",
            &name,
            "--publish",
            &publish,
        ];
        for variable in env {
            args.extend(["--env", variable]);
        }
        args.push(image);
        docker(&args);
        let mut container = Self { name, port: 0 };
        let mapped = docker(&["port", &container.name, &database_port.to_string()]);
        container.port = mapped
            .lines()
            .next()
            .and_then(|line| line.rsplit(':').next())
            .and_then(|port| port.parse().ok())
            .expect("a published port");
        container
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", "--volumes", &self.name])
            .output();
    }
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(args)
        .output()
        .expect("docker runs");
    assert!(
        out.status.success(),
        "docker {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[derive(Default)]
pub struct Catalog {
    pub tables: Vec<DiscoveredTable>,
}

impl Catalog {
    /// The columns of `table` that the catalog offers to sort, in the order of the table.
    pub fn sortable(&self, table: &str) -> Vec<&str> {
        let found = self
            .tables
            .iter()
            .find(|found| found.name == table)
            .unwrap_or_else(|| panic!("no table {table}"));
        found
            .columns
            .iter()
            .filter(|column| column.is_indexed)
            .map(|column| column.name.as_str())
            .collect()
    }
}

impl DiscoverSink for Catalog {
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

/// The first column of every row of a table, page after page, and the cursors at `stops`, which
/// count rows from the start.
pub async fn walk(
    connector: &dyn Connector,
    context: &ConnectorContext<'_>,
    request: &PreviewRequest,
    stops: &[usize],
) -> (Vec<i64>, Vec<PageCursor>) {
    let mut ids = Vec::new();
    let mut cursors = Vec::new();
    let mut request = request.clone();
    let largest = request.page_size;
    loop {
        let stop = stops.iter().find(|stop| **stop > ids.len());
        request.page_size = stop.map_or(largest, |stop| {
            largest.min(u32::try_from(stop - ids.len()).unwrap())
        });
        let page = connector.browse_page(context, &request).await.unwrap();
        ids.extend(page.rows.iter().map(|row| match row[0] {
            CellValue::Int64(id) => id,
            // The largest numbers do not fit, and only their count matters.
            CellValue::Uint64(id) => i64::try_from(id).unwrap_or(i64::MAX),
            ref other => panic!("an id, not {other:?}"),
        }));
        let Some(next) = page.next_cursor else {
            return (ids, cursors);
        };
        if stops.contains(&ids.len()) {
            cursors.push(next.clone());
        }
        request.cursor = Some(next);
    }
}

/// Fails with the first place where the pages differ from one ordered query.
pub fn assert_same_rows(found: &[i64], expected: &[i64], case: &str) {
    let differs = found.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(differs, None, "{case}: the rows differ from one query");
    assert_eq!(found.len(), expected.len(), "{case}: rows lost or repeated");
}

/// The cursor of a browser that changed one value of a real one.
pub fn forged(cursor: &PageCursor, index: usize, value: &serde_json::Value) -> PageCursor {
    let PageCursor::Keyset(token) = cursor else {
        panic!("not a cursor by key: {cursor:?}");
    };
    let mut marker: serde_json::Value = serde_json::from_str(token).unwrap();
    marker["values"][index] = value.clone();
    PageCursor::Keyset(marker.to_string())
}

/// Fails unless the connector refuses `cursor` as one that no page made.
pub async fn assert_refused_cursor(
    connector: &dyn Connector,
    context: &ConnectorContext<'_>,
    request: &PreviewRequest,
    cursor: PageCursor,
) {
    let mut request = request.clone();
    let case = format!("{:?} {cursor:?}", request.sort);
    request.cursor = Some(cursor);
    match connector.browse_page(context, &request).await {
        Ok(page) => panic!("{case}: taken, {} rows", page.rows.len()),
        Err(error) => assert_eq!(
            error.code,
            ConnectorErrorCode::InvalidConfig,
            "{case}: {error}"
        ),
    }
}
