//! No answer and no answer time tells whether an address has an account, and sign-up can be
//! closed without showing who may register.

mod support;

use std::time::{Duration, Instant};

use axum::{body::Body, http::Response};
use data2dash_server::state::AppState;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    accounts::{Api, PASSWORD, new_address},
    mail,
};
use tokio::net::TcpListener;

/// Everything of an answer that a stranger sees, but for the ID of the request.
async fn seen(response: Response<Body>) -> (u16, Vec<(String, String)>, String) {
    let status = response.status().as_u16();
    let mut headers: Vec<_> = response
        .headers()
        .iter()
        .filter(|(name, _)| *name != "x-request-id")
        .map(|(name, value)| (name.to_string(), format!("{value:?}")))
        .collect();
    headers.sort();
    (status, headers, support::text(response).await)
}

/// One address without an account, one with a confirmed and one with an unconfirmed account.
async fn three_addresses(api: &Api) -> [String; 3] {
    let [unknown, confirmed, unconfirmed] = [new_address(), new_address(), new_address()];
    api.account(&confirmed, PASSWORD).await;
    api.register(&unconfirmed, PASSWORD).await;
    [unknown, confirmed, unconfirmed]
}

#[sqlx::test]
async fn register_forgot_and_resend_answer_alike(db: PgPool) {
    let api = Api::new(db);
    let addresses = three_addresses(&api).await;

    for (path, password) in [
        ("/api/v1/auth/register", Some(PASSWORD)),
        ("/api/v1/auth/forgot-password", None),
        ("/api/v1/auth/resend", None),
    ] {
        let mut answers = Vec::new();
        for email in &addresses {
            let body = json!({ "email": email, "password": password });
            answers.push(seen(api.post(path, body).await).await);
        }
        api.settled().await;

        assert_eq!(answers[0].0, 202, "{path}");
        assert_eq!(answers[0], answers[1], "{path}");
        assert_eq!(answers[0], answers[2], "{path}");
    }
}

#[sqlx::test]
async fn only_the_owner_of_an_address_learns_about_the_account(db: PgPool) {
    let api = Api::new(db);
    let [unknown, confirmed, unconfirmed] = three_addresses(&api).await;

    for email in [&unknown, &confirmed, &unconfirmed] {
        api.post("/api/v1/auth/forgot-password", json!({ "email": email }))
            .await;
    }
    // Emails that are sent at the same time arrive in any order.
    api.settled().await;
    api.register(&confirmed, "a password of a stranger").await;

    assert!(mail::inbox(&unknown).await.is_empty());
    let subjects: Vec<_> = mail::inbox(&confirmed)
        .await
        .into_iter()
        .map(|email| email.subject)
        .collect();
    assert_eq!(subjects[0], "You already have an account");
    assert_eq!(subjects[1], "Set a new password");
    // An unconfirmed account can only confirm its address.
    let waiting = mail::inbox(&unconfirmed).await;
    assert_eq!(waiting.len(), 2);
    assert_eq!(waiting[0].subject, "Confirm your email address");
    // The stranger changed nothing.
    api.login(&confirmed, PASSWORD).await;
}

#[sqlx::test]
async fn login_answers_alike(db: PgPool) {
    let api = Api::new(db);
    let [unknown, confirmed, unconfirmed] = three_addresses(&api).await;

    let no_account = seen(api.try_login(&unknown, PASSWORD).await).await;
    let wrong_password = seen(api.try_login(&confirmed, "a wrong password").await).await;
    let not_confirmed = seen(api.try_login(&unconfirmed, PASSWORD).await).await;

    assert_eq!(no_account.0, 401);
    assert_eq!(no_account, wrong_password);
    assert_eq!(no_account, not_confirmed);
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times[times.len() / 2]
}

#[sqlx::test]
async fn login_takes_as_long_without_an_account(db: PgPool) {
    let api = Api::new(db);
    let (unknown, confirmed) = (new_address(), new_address());
    api.account(&confirmed, PASSWORD).await;

    let mut times = [Vec::new(), Vec::new()];
    for _ in 0..9 {
        for (email, times) in [&unknown, &confirmed].into_iter().zip(&mut times) {
            let start = Instant::now();
            api.try_login(email, "a wrong password").await;
            times.push(start.elapsed());
        }
    }
    let [without, with] = times.map(median);

    // Without the hashing for unknown addresses, they would be many times faster.
    assert!(
        without > with / 2 && with > without / 2,
        "{without:?} without an account, {with:?} with one"
    );
}

/// A server whose mail server accepts connections and never says a word.
async fn with_silent_mail_server(db: PgPool) -> (Api, TcpListener) {
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port().to_string();
    let config = support::config(&[("D2D_SMTP_PORT", &port)]);
    (Api::with(AppState::new(db, config)), silent)
}

#[sqlx::test]
async fn no_answer_waits_for_the_email(db: PgPool) {
    let working = Api::new(db.clone());
    let addresses = three_addresses(&working).await;
    let (api, _silent) = with_silent_mail_server(db).await;

    for path in [
        "/api/v1/auth/register",
        "/api/v1/auth/forgot-password",
        "/api/v1/auth/resend",
    ] {
        for email in &addresses {
            let body = json!({ "email": email, "password": PASSWORD });
            let answer = tokio::time::timeout(Duration::from_secs(5), api.post(path, body));

            assert_eq!(
                answer.await.expect("answers at once").status(),
                202,
                "{path}"
            );
        }
    }
}

fn closed(db: PgPool, allowed: &str) -> Api {
    let config = support::config(&[
        ("D2D_SIGNUP", "closed"),
        ("D2D_SIGNUP_ALLOWED_EMAILS", allowed),
    ]);
    Api::with(AppState::new(db, config))
}

#[sqlx::test]
async fn a_closed_signup_answers_alike_and_creates_nothing(db: PgPool) {
    let (allowed, stranger) = (new_address(), new_address());
    let api = closed(db.clone(), &allowed.to_uppercase());
    let register = |email: &str| {
        let body: Value = json!({ "email": email, "password": PASSWORD });
        api.post("/api/v1/auth/register", body)
    };

    let for_stranger = seen(register(&stranger).await).await;
    let for_allowed = seen(register(&allowed).await).await;
    api.settled().await;

    assert_eq!(for_stranger.0, 202);
    assert_eq!(for_stranger, for_allowed);
    assert!(mail::inbox(&stranger).await.is_empty());
    assert_eq!(mail::inbox(&allowed).await.len(), 1);
    let accounts: Vec<String> = sqlx::query_scalar("SELECT email FROM users")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(accounts, [allowed]);
}

#[sqlx::test]
async fn a_later_registration_does_not_change_the_password_of_a_link(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    api.register(&email, PASSWORD).await;
    let own_link = mail::inbox(&email).await[0].token("verify");

    api.register(&email, "a password of a stranger").await;
    let confirmed = api
        .post("/api/v1/auth/verify", json!({ "token": own_link }))
        .await;

    assert_eq!(confirmed.status(), 204);
    let stranger = api.try_login(&email, "a password of a stranger").await;
    assert_eq!(stranger.status(), 401);
    api.login(&email, PASSWORD).await;
}
