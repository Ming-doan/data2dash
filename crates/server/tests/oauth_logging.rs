//! Codes, tokens and secrets of a provider login never reach a log, not even at `trace`.
//! This file holds one test, because it sets the logger of the whole process.

mod support;

use std::sync::{Arc, Mutex};

use data2dash_server::logging;
use serde_json::json;
use sqlx::PgPool;
use support::{
    accounts::new_address,
    oauth::{self, PROVIDERS, arrive, start},
    provider::{CLIENT_SECRET, Person},
};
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
async fn provider_secrets_never_reach_the_logs(db: PgPool) {
    let output = Output::default();
    let writer = output.clone();
    logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();
    let (api, fake) = oauth::setup(db.clone()).await;
    let person = Person::new(&new_address());
    let mut secrets = vec![CLIENT_SECRET.to_owned(), "@example.com".to_owned()];
    let value = |cookie: &str| cookie.split_once('=').unwrap().1.to_owned();

    for provider in PROVIDERS {
        let trip = start(&api, provider, json!({})).await;
        let callback = fake.consent(&trip.authorize, &person).await;
        let arrival = arrive(&api, &callback, &[&trip.cookie]).await;
        secrets.push(value(&trip.cookie));
        secrets.extend(arrival.session.as_deref().map(value));
        secrets.extend(callback.query_pairs().map(|(_, value)| value.into_owned()));

        // A code that the provider refuses.
        let trip = start(&api, provider, json!({})).await;
        let callback = fake.consent(&trip.authorize, &person).await;
        sqlx::query("UPDATE oauth_flows SET pkce_verifier = repeat('b', 43)")
            .execute(&db)
            .await
            .unwrap();
        arrive(&api, &callback, &[&trip.cookie]).await;
    }
    fake.break_profile();
    oauth::login(&api, &fake, "google", &person).await;
    secrets.extend(fake.secrets());

    let logs = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains(r#""route":"/api/auth/{provider}/callback""#),
        "{logs}"
    );
    assert!(logs.contains("the provider refused a code"), "{logs}");
    assert!(logs.contains("invalid_grant"), "{logs}");
    assert!(logs.contains("the provider gave no profile"), "{logs}");
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        assert!(
            !logs.contains(secret.as_str()),
            "{secret} is in the logs: {logs}"
        );
    }
}
