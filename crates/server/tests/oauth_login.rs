//! Register and log in with Google and GitHub, and which account such a login opens.

mod support;

use serde_json::json;
use sqlx::PgPool;
use support::{
    accounts::{Api, PASSWORD, error, new_address},
    oauth::{self, PROVIDERS, account_id, count, link, linked, login},
    provider::{Address, FakeProvider, Person},
};

async fn password_and_confirmation(db: &PgPool, email: &str) -> (Option<String>, bool) {
    sqlx::query_as(
        "SELECT password_hash, email_verified_at IS NOT NULL FROM users WHERE email = $1",
    )
    .bind(email)
    .fetch_one(db)
    .await
    .unwrap()
}

/// The live deployment is served over `https`, local development over `http://localhost:8080`.
/// The callback addresses and the cookie names follow the public address.
async fn registers_on(db: PgPool, public_url: &str, session_cookie: &str, flow_cookie: &str) {
    let fake = FakeProvider::start().await;
    let mut variables = oauth::CLIENTS.to_vec();
    variables.push(("D2D_PUBLIC_URL", public_url));
    let mut state = data2dash_server::state::AppState::new(db.clone(), support::config(&variables));
    state.accounts.use_providers_at(&fake.url);
    let api = Api::with(state);

    for provider in PROVIDERS {
        let email = new_address();
        let person = Person::new(&email);
        // The browser sends `Origin` with the address that the server has.
        let start = axum::http::Request::post(format!("/api/v1/auth/oauth/{provider}/start"))
            .header("origin", public_url)
            .header("content-type", "application/json")
            .body("{}".into())
            .unwrap();
        let trip = oauth::trip(support::send(&api.app, "198.51.100.7", start).await).await;
        assert!(trip.cookie.starts_with(flow_cookie), "{}", trip.cookie);

        let callback = fake.consent(&trip.authorize, &person).await;
        let expected = format!("{public_url}/api/auth/{provider}/callback");
        assert_eq!(callback.as_str().split('?').next().unwrap(), expected);

        let arrival = oauth::arrive(&api, &callback, &[&trip.cookie]).await;
        assert_eq!(arrival.location.as_str(), format!("{public_url}/app"));
        assert!(arrival.session().starts_with(session_cookie));
        let me = api.get("/api/v1/auth/me", arrival.session()).await;
        assert_eq!(support::json(me).await["email"], email);
        // The provider proved the address, and no password exists.
        assert_eq!(password_and_confirmation(&db, &email).await, (None, true));
        assert_eq!(linked(&api, arrival.session()).await, [provider]);
    }
}

#[sqlx::test]
async fn a_new_user_registers_with_each_provider_on_a_live_address(db: PgPool) {
    registers_on(
        db,
        support::PUBLIC_URL,
        "__Host-d2d_session=",
        "__Host-d2d_oauth=",
    )
    .await;
}

#[sqlx::test]
async fn a_new_user_registers_with_each_provider_on_localhost(db: PgPool) {
    registers_on(db, "http://localhost:8080", "d2d_session=", "d2d_oauth=").await;
}

#[sqlx::test]
async fn an_unverified_address_is_refused(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;

    for provider in PROVIDERS {
        let arrival = login(&api, &fake, provider, &Person::unverified(&new_address())).await;

        assert_eq!(arrival.page(), "/login?error=oauth_email_unverified");
        assert_eq!(arrival.session, None);
    }
    assert_eq!(count(&db, "users").await, 0);
    assert_eq!(count(&db, "identities").await, 0);
}

#[sqlx::test]
async fn github_takes_only_the_verified_primary_address(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (primary, other, public) = (new_address(), new_address(), new_address());
    let address = |email: &str, primary, verified| Address {
        email: email.into(),
        primary,
        verified,
    };

    // A verified address that is not the primary one, and a public one, are not enough.
    let mut person = Person::new(&primary);
    person.addresses = vec![address(&primary, true, false), address(&other, false, true)];
    person.public_email = Some(public.clone());
    let arrival = login(&api, &fake, "github", &person).await;
    assert_eq!(arrival.error().as_deref(), Some("oauth_email_unverified"));
    person.addresses = vec![address(&other, false, true)];
    let arrival = login(&api, &fake, "github", &person).await;
    assert_eq!(arrival.error().as_deref(), Some("oauth_email_unverified"));
    assert_eq!(count(&db, "users").await, 0);

    person.addresses = vec![address(&other, false, true), address(&primary, true, true)];
    let arrival = login(&api, &fake, "github", &person).await;
    let me = api.get("/api/v1/auth/me", arrival.session()).await;
    assert_eq!(support::json(me).await["email"], primary);
}

#[sqlx::test]
async fn an_address_that_accounts_cannot_hold_is_refused(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;

    let person = Person::new("üser@example.com");
    let arrival = login(&api, &fake, "google", &person).await;

    assert_eq!(arrival.error().as_deref(), Some("invalid_email"));
    assert_eq!(count(&db, "users").await, 0);
}

#[sqlx::test]
async fn the_id_at_the_provider_decides_the_account_not_the_address(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;

    for provider in PROVIDERS {
        let (old, new) = (new_address(), new_address());
        let mut person = Person::new(&old);
        let first = login(&api, &fake, provider, &person).await;
        let account = account_id(&api, first.session()).await;
        // Somebody else's account with the address that the person moves to.
        let other = login(&api, &fake, "google", &Person::new(&new)).await;

        person.addresses[0].email.clone_from(&new);
        let after = login(&api, &fake, provider, &person).await;
        assert_eq!(account_id(&api, after.session()).await, account);
        assert_ne!(account_id(&api, other.session()).await, account);

        // Another person who now has the old address is not let into the account.
        let stranger = login(&api, &fake, provider, &Person::new(&old)).await;
        assert_eq!(stranger.error().as_deref(), Some("oauth_account_exists"));
        assert_eq!(stranger.session, None);
    }
    assert_eq!(count(&db, "users").await, 4);
}

#[sqlx::test]
async fn an_account_with_a_password_is_linked_only_after_its_owner_logs_in(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;

    for provider in PROVIDERS {
        let email = new_address();
        api.account(&email, PASSWORD).await;
        let person = Person::new(&email);

        let refused = login(&api, &fake, provider, &person).await;
        assert_eq!(refused.page(), "/login?error=oauth_account_exists");
        assert_eq!(refused.session, None);

        let session = api.login(&email, PASSWORD).await;
        assert!(
            linked(&api, &session).await.is_empty(),
            "nothing was linked"
        );
        let body = json!({ "password": PASSWORD });
        let added = link(&api, &fake, provider, &person, &session, body).await;
        assert_eq!(added.page(), "/app");

        let after = login(&api, &fake, provider, &person).await;
        let account = account_id(&api, &session).await;
        assert_eq!(account_id(&api, after.session()).await, account);
    }
}

#[sqlx::test]
async fn an_account_without_a_password_links_after_a_login_at_its_provider(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let email = new_address();
    let (at_google, at_github) = (Person::new(&email), Person::new(&email));
    login(&api, &fake, "google", &at_google).await;

    let refused = login(&api, &fake, "github", &at_github).await;
    assert_eq!(refused.error().as_deref(), Some("oauth_account_exists"));
    assert_eq!(count(&db, "identities").await, 1);

    let session = login(&api, &fake, "google", &at_google).await;
    let session = session.session();
    let added = link(&api, &fake, "github", &at_github, session, json!({})).await;
    assert_eq!(added.page(), "/app");

    let after = login(&api, &fake, "github", &at_github).await;
    let account = account_id(&api, session).await;
    assert_eq!(account_id(&api, after.session()).await, account);
}

#[sqlx::test]
async fn an_account_without_a_password_gets_one_by_email(db: PgPool) {
    let (api, fake) = oauth::setup(db).await;
    let email = new_address();
    let person = Person::new(&email);
    let arrival = login(&api, &fake, "google", &person).await;
    let account = account_id(&api, arrival.session()).await;
    let early = api.try_login(&email, PASSWORD).await;
    assert_eq!(error(early).await, (401, "invalid_credentials".into()));

    let token = api.reset_token(&email).await;
    let body = json!({ "token": token, "password": PASSWORD });
    api.post("/api/v1/auth/reset-password", body).await;

    let session = api.login(&email, PASSWORD).await;
    assert_eq!(account_id(&api, &session).await, account);
}

#[sqlx::test]
async fn a_provider_confirms_an_address_that_a_stranger_registered(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let email = new_address();
    api.register(&email).await;
    let link_in_email = api.confirm_token(&email).await;

    let arrival = login(&api, &fake, "google", &Person::new(&email)).await;

    assert_eq!(arrival.page(), "/app");
    assert_eq!(password_and_confirmation(&db, &email).await, (None, true));
    assert_eq!(count(&db, "users").await, 1);
    // The link that was sent before is of no use any more.
    let answer = api.verify(&link_in_email, PASSWORD).await;
    assert_eq!(error(answer).await, (400, "link_invalid".into()));
}

#[sqlx::test]
async fn closed_sign_up_and_its_list_apply(db: PgPool) {
    let listed = new_address();
    let fake = FakeProvider::start().await;
    let closed = [
        ("D2D_SIGNUP", "closed"),
        ("D2D_SIGNUP_ALLOWED_EMAILS", listed.as_str()),
    ];
    let api = oauth::api(db.clone(), &fake, &closed);

    for provider in PROVIDERS {
        let refused = login(&api, &fake, provider, &Person::new(&new_address())).await;
        assert_eq!(refused.page(), "/login?error=signup_closed");
        assert_eq!(refused.session, None);
    }
    assert_eq!(count(&db, "users").await, 0);

    let person = Person::new(&listed);
    login(&api, &fake, "github", &person).await.session();

    // An account that exists keeps working when the list no longer has it.
    let emptied = oauth::api(db, &fake, &[("D2D_SIGNUP", "closed")]);
    login(&emptied, &fake, "github", &person).await.session();
}

#[sqlx::test]
async fn a_provider_without_a_client_is_off(db: PgPool) {
    let fake = FakeProvider::start().await;
    let only_google = &oauth::CLIENTS[..2];
    let config = support::config(only_google);
    let api = Api::with(data2dash_server::state::AppState::new(db, config));

    let answer = support::get(&api.app, "/api/v1/auth/providers").await;
    assert_eq!(
        support::json(answer).await,
        json!({ "providers": ["google"] })
    );
    let answer = api.post("/api/v1/auth/oauth/github/start", json!({})).await;
    assert_eq!(error(answer).await, (404, "not_found".into()));
    // As is a provider that does not exist.
    let answer = api.post("/api/v1/auth/oauth/x/start", json!({})).await;
    assert_eq!(error(answer).await, (404, "not_found".into()));
    assert_eq!(fake.token_requests(), 0);

    let none = Api::new(api.state.db.clone());
    let answer = support::get(&none.app, "/api/v1/auth/providers").await;
    assert_eq!(support::json(answer).await, json!({ "providers": [] }));
}

#[sqlx::test]
async fn without_a_test_the_providers_are_google_and_github(db: PgPool) {
    let api = Api::with(data2dash_server::state::AppState::new(
        db,
        support::config(&oauth::CLIENTS),
    ));

    for (provider, page) in [
        ("google", "https://accounts.google.com/o/oauth2/v2/auth?"),
        ("github", "https://github.com/login/oauth/authorize?"),
    ] {
        let trip = oauth::start(&api, provider, json!({})).await;
        assert!(trip.authorize.starts_with(page), "{}", trip.authorize);
    }
}
