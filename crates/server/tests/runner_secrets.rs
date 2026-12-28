//! Codes and private keys never reach a log of the server or the runner, not even at `trace`,
//! and never the database. This file holds one test, because it sets the logger of the whole
//! process.

mod runner_support;
mod support;

use std::sync::{Arc, Mutex};

use data2dash_protocol::identity::Base64;
use data2dash_runner::client::GaveUp;
use runner_support::pairing::{Hand, Owner, credentials, run, start, until};
use sqlx::PgPool;
use support::folder::TestFolder;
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
async fn codes_and_private_keys_stay_where_they_belong(db: PgPool) {
    let output = Output::default();
    let writer = output.clone();
    // The filter of the server and the runner: libraries never below `info`.
    data2dash_server::logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let folder = TestFolder::new();

    let mut runner = run(&server, &folder, Some(&code));
    runner.online().await;
    let online = until(&owner, |runner| runner["status"] == "online").await;
    let used = run(&server, &TestFolder::new(), Some(&code));
    assert!(matches!(used.gave_up().await, GaveUp::PairingCodeInvalid));
    let (_, unused) = owner.create().await;
    Hand::new().log_in(&server, id).await;
    owner.revoke(id).await;
    assert!(matches!(runner.gave_up().await, GaveUp::Revoked));

    let stored: Vec<String> = sqlx::query_scalar("SELECT runners::text FROM runners")
        .fetch_all(&db)
        .await
        .unwrap();
    let stored = stored.join("\n");
    let logs = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("a runner was paired"), "{logs}");
    assert!(logs.contains("a runner was revoked"), "{logs}");
    let credentials = credentials(&server, &folder, None);
    let signing_key = credentials.identity().signing_key().to_bytes();
    let file = std::fs::read_to_string(folder.join("identity.json")).unwrap();
    let file: serde_json::Value = serde_json::from_str(&file).unwrap();
    let sealing_key = Base64::<32>::decode(file["sealing_key"].as_str().unwrap()).unwrap();

    let mut secrets = Vec::new();
    for code in [&code, &unused] {
        secrets.extend([code.to_string(), code.to_string().replace('-', "")]);
    }
    for key in [signing_key, sealing_key.0] {
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        secrets.extend([Base64(key).encode(), hex, format!("{key:?}")]);
    }
    for secret in secrets {
        assert!(!logs.contains(&secret), "a secret is in the logs");
        assert!(!stored.contains(&secret), "a secret is in the database");
    }
    assert!(online["keys"]["sealing_key"].is_string());
}
