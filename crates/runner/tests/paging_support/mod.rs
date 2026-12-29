//! A database in a container with a hard limit of memory, and helpers of the tests of the pages.

use std::process::Command;

use data2dash_protocol::sources::DiscoveredTable;
use data2dash_runner::connectors::{ConnectorError, DiscoverSink};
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
