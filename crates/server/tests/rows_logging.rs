//! No value of a row reaches a log of the server or of the runner, not even at `trace`. This file
//! holds one test because it installs the process-wide tracing subscriber.

mod rows_support;
mod runner_support;
mod support;

use std::sync::{Arc, Mutex};

use axum::http::Method;
use rows_support::{rows_path, scripted, setup, start_runner};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Notify;
use tracing_subscriber::{EnvFilter, util::SubscriberInitExt};

use support::folder::TestFolder;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[sqlx::test]
async fn no_value_of_a_row_reaches_a_log(db: PgPool) {
    let logs = Logs::default();
    let writer = logs.clone();
    data2dash_server::logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();
    let setup = setup(db).await;
    let folder = TestFolder::new();
    let _runner = start_runner(&setup, &folder, |_| scripted(Arc::new(Notify::new()))).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;
    let (orders, ..) = setup.table(&catalog, "orders").await;
    let (failing, ..) = setup.table(&catalog, "fail:internal").await;

    for table_id in [orders, failing] {
        let path = rows_path(setup.project_id, catalog.source_id, table_id);
        // The scripted runner gives the marker back as a value of a row.
        let body = json!({ "cursor": "value-in-a-row-4712" });
        setup.owner.request(Method::POST, &path, Some(body)).await;
    }

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("/rows"), "nothing was logged");
    for value in ["value-in-a-row-4712", "value-in-an-error-4711"] {
        assert!(!logs.contains(value), "{value} is in the logs");
    }
}
