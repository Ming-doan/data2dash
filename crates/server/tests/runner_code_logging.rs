//! A pairing code never reaches the log of the server, not even at `trace`. This file holds one
//! test, because it sets the logger of the whole process.

mod runner_support;
mod support;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use data2dash_server::logging;
use runner_support::pairing::{Hand, Owner, code, start};
use serde_json::json;
use sqlx::PgPool;
use tracing_subscriber::{EnvFilter, util::SubscriberInitExt};

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[sqlx::test]
async fn pairing_codes_never_reach_the_log(db: PgPool) {
    let output = Output::default();
    let writer = output.clone();
    logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();

    let server = start(db).await;
    let ada = Owner::new(&server).await;
    let name = Some(json!({ "name": "Laptop" }));
    let (_, created) = ada.request(Method::POST, "", name).await;
    let path = format!(
        "/{}/pairing-code",
        created["runner"]["id"].as_str().unwrap()
    );
    let (status, renewed) = ada.request(Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    // The replaced code is refused, and the new one pairs.
    let old = code(&created["pairing"]);
    let new = code(&renewed);
    let refused = Hand::new().pair(&server, &old).await;
    assert_eq!(refused["code"], "pairing_code_invalid", "{refused}");
    assert_eq!(Hand::new().pair(&server, &new).await["type"], "welcome");
    // And it works only once.
    let used = Hand::new().pair(&server, &new).await;
    assert_eq!(used["code"], "pairing_code_invalid", "{used}");

    let log = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("a runner was paired"), "the log was caught");
    for code in [old, new] {
        let code = code.to_string();
        for form in [code.clone(), code.replace('-', "")] {
            assert!(!log.contains(&form), "{log}");
        }
    }
}
