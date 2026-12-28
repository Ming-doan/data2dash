//! Passwords, tokens and addresses never reach a log, not even at `trace`.
//! This file holds one test, because it sets the logger of the whole process.

mod support;

use std::sync::{Arc, Mutex};

use data2dash_server::{logging, state::AppState};
use serde_json::json;
use sqlx::PgPool;
use support::accounts::{Api, PASSWORD, new_address, session_cookie};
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
async fn account_secrets_never_reach_the_logs(db: PgPool) {
    let output = Output::default();
    let writer = output.clone();
    logging::subscriber(EnvFilter::new("trace"), move || writer.clone()).init();
    let api = Api::new(db.clone());
    let email = new_address();
    let new_password = "another long password";

    api.register(&email).await;
    let confirm = api.confirm_token(&email).await;
    let confirmed = session_cookie(&api.verify(&confirm, PASSWORD).await);
    let cookie = api.login(&email, PASSWORD).await;
    api.try_login(&email, "a wrong password").await;
    assert!(api.is_logged_in(&cookie).await);
    let reset = api.reset_token(&email).await;
    let body = json!({ "token": reset, "password": new_password });
    api.post("/api/v1/auth/reset-password", body).await;
    // A body with a wrong type, which the rejection of axum quotes.
    api.post(
        "/api/v1/auth/login",
        json!({ "email": email, "password": 90210 }),
    )
    .await;

    // A mail server that is down.
    let config = support::config(&[("D2D_SMTP_PORT", "1")]);
    let broken = Api::with(AppState::new(db, config));
    broken.register(&new_address()).await;

    let logs = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains(r#""route":"/api/v1/auth/login""#), "{logs}");
    assert!(logs.contains("could not send an email"), "{logs}");
    let token_of = |cookie: &str| cookie.split_once('=').unwrap().1.to_owned();
    let (token, first_token) = (token_of(&cookie), token_of(&confirmed));
    for secret in [
        PASSWORD,
        new_password,
        "a wrong password",
        "90210",
        confirm.as_str(),
        reset.as_str(),
        token.as_str(),
        first_token.as_str(),
        "@example.com",
    ] {
        assert!(!logs.contains(secret), "{secret} is in the logs: {logs}");
    }
}
