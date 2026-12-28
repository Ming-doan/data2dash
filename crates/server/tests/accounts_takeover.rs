//! Somebody who registers the address of another person gets no way into the account, in
//! whichever order the two act.

mod support;

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use support::accounts::{Api, PASSWORD, error, new_address};

const STRANGERS_PASSWORD: &str = "a password of a stranger";

/// A registration as an attacker sends it, with a password that the server does not read.
async fn stranger_registers(api: &Api, email: &str) {
    let body = json!({ "email": email, "password": STRANGERS_PASSWORD });
    let answer = api.post("/api/v1/auth/register", body).await;
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
    api.settled().await;
}

/// The owner of the address follows the newest link in their inbox.
async fn assert_only_the_owner_gets_in(api: &Api, email: &str) {
    let token = api.confirm_token(email).await;
    assert_eq!(api.verify(&token, PASSWORD).await.status(), StatusCode::OK);

    let stranger = api.try_login(email, STRANGERS_PASSWORD).await;
    assert_eq!(stranger.status(), StatusCode::UNAUTHORIZED);
    api.login(email, PASSWORD).await;
}

#[sqlx::test]
async fn a_stranger_registers_first(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();

    stranger_registers(&api, &email).await;

    assert_only_the_owner_gets_in(&api, &email).await;
}

#[sqlx::test]
async fn a_stranger_registers_after_the_owner_who_asks_again(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    api.register(&email).await;

    stranger_registers(&api, &email).await;
    api.post("/api/v1/auth/resend", json!({ "email": email }))
        .await;
    api.settled().await;

    assert_only_the_owner_gets_in(&api, &email).await;
}

#[sqlx::test]
async fn a_stranger_registers_and_the_owner_forgets_the_password(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();

    stranger_registers(&api, &email).await;
    api.post("/api/v1/auth/forgot-password", json!({ "email": email }))
        .await;
    api.settled().await;

    assert_only_the_owner_gets_in(&api, &email).await;
}

#[sqlx::test]
async fn no_password_is_kept_before_the_address_is_confirmed(db: PgPool) {
    let api = Api::new(db.clone());
    let email = new_address();

    stranger_registers(&api, &email).await;

    let passwords: i64 = sqlx::query_scalar("SELECT count(password_hash) FROM users")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(passwords, 0);
    let login = api.try_login(&email, STRANGERS_PASSWORD).await;
    assert_eq!(error(login).await, (401, "invalid_credentials".to_owned()));
}

#[sqlx::test]
async fn one_confirmation_ends_all_links_of_the_account(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    api.register(&email).await;
    let first = api.confirm_token(&email).await;
    api.register(&email).await;
    let second = api.confirm_token(&email).await;
    assert_ne!(first, second);

    assert_eq!(api.verify(&second, PASSWORD).await.status(), StatusCode::OK);

    let answer = api.verify(&first, STRANGERS_PASSWORD).await;
    assert_eq!(error(answer).await, (400, "link_invalid".to_owned()));
    api.login(&email, PASSWORD).await;
}
