//! Register, confirm, log in, and reset a forgotten password, with the emails in Mailpit.

mod support;

use axum::http::{Method, Request, StatusCode, header};
use serde_json::json;
use sqlx::PgPool;
use support::{
    accounts::{Api, PASSWORD, error, new_address, session_cookie},
    mail,
};

const NEW_PASSWORD: &str = "another long password";

fn refused(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

/// The seconds until the newest link expires.
async fn link_lifetime(db: &PgPool) -> f64 {
    sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - created_at)::float8
         FROM email_tokens ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

async fn expire_links(db: &PgPool) {
    sqlx::query("UPDATE email_tokens SET expires_at = now()")
        .execute(db)
        .await
        .unwrap();
}

#[sqlx::test]
async fn an_account_is_confirmed_by_email_and_logged_in(db: PgPool) {
    let api = Api::new(db.clone());
    let email = new_address();

    api.register(&email).await;
    let early = api.try_login(&email, PASSWORD).await;
    assert_eq!(error(early).await, refused(401, "invalid_credentials"));
    assert_eq!(link_lifetime(&db).await, 24.0 * 60.0 * 60.0);

    let message = &mail::inbox(&email).await[0];
    assert_eq!(message.subject, "Confirm your email address");
    assert!(message.text.contains("Nothing happens"));
    let token = message.token("verify");
    assert!(message.html.contains(&format!("/verify#token={token}\"")));
    assert!(message.html.contains("<html lang=\"en\">"));

    let confirmed = api.verify(&token, PASSWORD).await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let cookie = session_cookie(&confirmed);
    assert_eq!(support::json(confirmed).await["email"], email);
    assert!(api.is_logged_in(&cookie).await);

    let cookie = api
        .login(&format!("  {} ", email.to_uppercase()), PASSWORD)
        .await;
    let me = support::json(api.get("/api/v1/auth/me", &cookie).await).await;
    assert_eq!(me["email"], email);
}

#[sqlx::test]
async fn a_used_or_expired_confirmation_link_is_refused(db: PgPool) {
    let api = Api::new(db.clone());
    let (used, expired) = (new_address(), new_address());

    api.register(&used).await;
    let token = api.confirm_token(&used).await;
    assert_eq!(api.verify(&token, PASSWORD).await.status(), StatusCode::OK);
    let second = api.verify(&token, NEW_PASSWORD).await;
    assert_eq!(error(second).await, refused(400, "link_invalid"));
    api.login(&used, PASSWORD).await;

    api.register(&expired).await;
    let token = api.confirm_token(&expired).await;
    expire_links(&db).await;
    let late = api.verify(&token, PASSWORD).await;
    assert_eq!(error(late).await, refused(400, "link_invalid"));
    let login = api.try_login(&expired, PASSWORD).await;
    assert_eq!(login.status(), StatusCode::UNAUTHORIZED);

    // A new link works.
    let again = api
        .post("/api/v1/auth/resend", json!({ "email": expired }))
        .await;
    assert_eq!(again.status(), StatusCode::ACCEPTED);
    api.settled().await;
    let token = api.confirm_token(&expired).await;
    assert_eq!(api.verify(&token, PASSWORD).await.status(), StatusCode::OK);
    api.login(&expired, PASSWORD).await;
}

#[sqlx::test]
async fn a_refused_password_does_not_use_up_a_confirmation_link(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    api.register(&email).await;
    let token = api.confirm_token(&email).await;
    let long = "long ".repeat(52);

    for (password, code) in [
        ("too short", "password_too_short"),
        ("qwertyuiop", "password_too_common"),
        (long.as_str(), "password_too_long"),
    ] {
        let answer = api.verify(&token, password).await;

        assert_eq!(error(answer).await, refused(400, code), "{code}");
    }
    assert_eq!(api.verify(&token, PASSWORD).await.status(), StatusCode::OK);
}

#[sqlx::test]
async fn of_two_confirmations_with_one_link_only_one_succeeds(db: PgPool) {
    let api = Api::new(db.clone());
    let email = new_address();
    api.register(&email).await;
    let token = api.confirm_token(&email).await;

    let (first, second) = tokio::join!(
        api.verify(&token, PASSWORD),
        api.verify(&token, NEW_PASSWORD)
    );

    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 400]);
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
}

#[sqlx::test]
async fn a_forgotten_password_is_reset_once(db: PgPool) {
    let api = Api::new(db.clone());
    let email = new_address();
    api.account(&email, PASSWORD).await;

    let token = api.reset_token(&email).await;
    assert_eq!(link_lifetime(&db).await, 30.0 * 60.0);
    assert_eq!(mail::inbox(&email).await[0].subject, "Set a new password");
    let reset = |token: &str, password: &str| {
        let body = json!({ "token": token, "password": password });
        api.post("/api/v1/auth/reset-password", body)
    };

    // A refused password does not use up the link.
    let weak = reset(&token, "password123").await;
    assert_eq!(error(weak).await, refused(400, "password_too_common"));
    assert_eq!(
        reset(&token, NEW_PASSWORD).await.status(),
        StatusCode::NO_CONTENT
    );
    let second = reset(&token, "a third long password").await;
    assert_eq!(error(second).await, refused(400, "link_invalid"));

    let old = api.try_login(&email, PASSWORD).await;
    assert_eq!(old.status(), StatusCode::UNAUTHORIZED);
    api.login(&email, NEW_PASSWORD).await;
}

#[sqlx::test]
async fn an_expired_reset_link_is_refused(db: PgPool) {
    let api = Api::new(db.clone());
    let email = new_address();
    api.account(&email, PASSWORD).await;

    let token = api.reset_token(&email).await;
    expire_links(&db).await;

    let body = json!({ "token": token, "password": NEW_PASSWORD });
    let answer = api.post("/api/v1/auth/reset-password", body).await;
    assert_eq!(error(answer).await, refused(400, "link_invalid"));
    api.login(&email, PASSWORD).await;
}

#[sqlx::test]
async fn of_two_requests_with_one_link_only_one_succeeds(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    api.account(&email, PASSWORD).await;
    let token = api.reset_token(&email).await;
    let reset = |password: &str| {
        let body = json!({ "token": token, "password": password });
        api.post("/api/v1/auth/reset-password", body)
    };

    let (first, second) = tokio::join!(reset(NEW_PASSWORD), reset("a third long password"));

    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [204, 400]);
}

#[sqlx::test]
async fn a_link_for_one_purpose_does_not_serve_another(db: PgPool) {
    let api = Api::new(db);
    let (waiting, confirmed) = (new_address(), new_address());
    api.register(&waiting).await;
    api.account(&confirmed, PASSWORD).await;
    let confirm = api.confirm_token(&waiting).await;
    let reset = api.reset_token(&confirmed).await;

    let body = json!({ "token": confirm, "password": NEW_PASSWORD });
    let as_reset = api.post("/api/v1/auth/reset-password", body).await;
    let as_confirmation = api.verify(&reset, NEW_PASSWORD).await;

    assert_eq!(error(as_reset).await, refused(400, "link_invalid"));
    assert_eq!(error(as_confirmation).await, refused(400, "link_invalid"));
}

#[sqlx::test]
async fn broken_addresses_are_refused(db: PgPool) {
    let api = Api::new(db.clone());

    for email in [
        "ada",
        "ada\u{200b}@example.com",
        "ａｄａ@example.com",
        "üser@example.com",
    ] {
        let body = json!({ "email": email });
        let answer = api.post("/api/v1/auth/register", body).await;

        assert_eq!(
            error(answer).await,
            refused(400, "invalid_email"),
            "{email}"
        );
    }
    let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(accounts, 0);
}

#[sqlx::test]
async fn emails_follow_the_language_of_the_request(db: PgPool) {
    let api = Api::new(db);
    let email = new_address();
    let body = json!({ "email": email });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/register")
        .header(header::ORIGIN, support::PUBLIC_URL)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT_LANGUAGE, "vi-VN,vi;q=0.9,en;q=0.8")
        .body(body.to_string().into())
        .unwrap();

    support::send(&api.app, "198.51.100.1", request).await;
    api.settled().await;

    let message = &mail::inbox(&email).await[0];
    assert_eq!(message.subject, "Xác nhận địa chỉ email của bạn");
    assert!(message.text.contains("trong 24 giờ"));
    assert!(message.text.contains("Sẽ không có gì xảy ra"));
    assert!(message.html.contains("<html lang=\"vi\">"));
    assert!(message.html.contains("Chọn mật khẩu</a>"));
}
