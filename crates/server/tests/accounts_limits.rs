//! Limits for each visitor address and for each account.

mod support;

use axum::{
    body::Body,
    http::{Request, Response, header},
};
use data2dash_server::state::AppState;
use serde_json::json;
use sqlx::PgPool;
use support::accounts::{Api, PASSWORD, new_address};

fn behind_a_proxy(db: PgPool) -> Api {
    let config = support::config(&[("D2D_TRUSTED_PROXIES", "192.0.2.1")]);
    Api::with(AppState::new(db, config))
}

/// A login that the trusted proxy forwards for `visitor`.
async fn login_from(api: &Api, visitor: &str, email: &str, password: &str) -> Response<Body> {
    let body = json!({ "email": email, "password": password }).to_string();
    let request = Request::post("/api/v1/auth/login")
        .header(header::ORIGIN, support::PUBLIC_URL)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", visitor)
        .body(body.into())
        .unwrap();
    support::send(&api.app, "192.0.2.1", request).await
}

#[sqlx::test]
async fn one_visitor_address_has_a_limit(db: PgPool) {
    let api = behind_a_proxy(db);
    let visitor = "203.0.113.1";

    // Each attempt is for another account, so only the address counts.
    for _ in 0..20 {
        let answer = login_from(&api, visitor, &new_address(), PASSWORD).await;
        assert_eq!(answer.status(), 401);
    }
    let refused = login_from(&api, visitor, &new_address(), PASSWORD).await;
    let elsewhere = login_from(&api, "203.0.113.2", &new_address(), PASSWORD).await;

    assert_eq!(refused.status(), 429);
    assert_eq!(support::json(refused).await["code"], "rate_limited");
    assert_eq!(elsewhere.status(), 401);
}

#[sqlx::test]
async fn a_stranger_cannot_lock_out_an_account(db: PgPool) {
    let api = behind_a_proxy(db);
    let email = new_address();
    api.account(&email, PASSWORD).await;

    // Ten guesses from one network, then it is refused, also with the right password.
    for _ in 0..10 {
        let answer = login_from(&api, "203.0.113.1", &email, "a wrong password").await;
        assert_eq!(answer.status(), 401);
    }
    let refused = login_from(&api, "203.0.113.1", &email, PASSWORD).await;
    assert_eq!(refused.status(), 429);
    let body = support::json(refused).await;
    assert_eq!(body["code"], "rate_limited");
    assert!(body["details"]["retry_after_seconds"].as_u64().unwrap() > 0);

    // Guesses from many networks.
    for network in 2..=12 {
        for _ in 0..10 {
            let visitor = format!("203.0.113.{network}");
            login_from(&api, &visitor, &email, "a wrong password").await;
        }
    }

    let owner = login_from(&api, "198.51.100.200", &email, PASSWORD).await;
    assert_eq!(owner.status(), 200);
}

#[sqlx::test]
async fn an_address_gets_only_a_few_emails(db: PgPool) {
    let (known, unknown) = (new_address(), new_address());
    // Another server made the account, so that neither address has used up anything here.
    Api::new(db.clone()).account(&known, PASSWORD).await;
    let api = Api::new(db);

    for path in [
        "/api/v1/auth/register",
        "/api/v1/auth/forgot-password",
        "/api/v1/auth/resend",
    ] {
        let mut answers = [Vec::new(), Vec::new()];
        for (email, answers) in [&known, &unknown].into_iter().zip(&mut answers) {
            for _ in 0..4 {
                let answer = api.post(path, json!({ "email": email })).await;
                answers.push(answer.status().as_u16());
            }
        }
        // The same for both, so the limit tells nothing about the account.
        assert_eq!(answers[0], answers[1], "{path}");
        assert_eq!(answers[0].last(), Some(&429), "{path}");
    }
    api.settled().await;
}

#[sqlx::test]
async fn asking_for_a_link_again_cannot_stop_a_registration(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    let resend = || api.post("/api/v1/auth/resend", json!({ "email": email }));

    for _ in 0..3 {
        assert_eq!(resend().await.status(), 202);
    }
    assert_eq!(resend().await.status(), 429);
    api.settled().await;

    api.register(&email).await;
    let token = api.confirm_token(&email).await;
    assert_eq!(api.verify(&token, PASSWORD).await.status(), 200);
}
