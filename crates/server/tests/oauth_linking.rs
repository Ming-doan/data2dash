//! Add and remove the providers of an account.

mod support;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    accounts::{Api, PASSWORD, error, new_address},
    oauth::{self, account_id, arrive, ask_to_link, count, link, linked, login, trip, unlink},
    provider::{FakeProvider, Person},
};

/// An account with a password and a session.
async fn with_password(api: &Api) -> (String, String) {
    let email = new_address();
    api.account(&email, PASSWORD).await;
    let session = api.login(&email, PASSWORD).await;
    (email, session)
}

/// An account that was registered at Google, with a session.
async fn at_google(api: &Api, fake: &FakeProvider) -> (Person, String) {
    let person = Person::new(&new_address());
    let arrival = login(api, fake, "google", &person).await;
    (person, arrival.session().to_owned())
}

fn password() -> Value {
    json!({ "password": PASSWORD })
}

async fn age_sessions(db: &PgPool) {
    sqlx::query("UPDATE sessions SET created_at = created_at - interval '11 minutes'")
        .execute(db)
        .await
        .unwrap();
}

#[sqlx::test]
async fn a_change_of_login_methods_needs_the_password(db: PgPool) {
    let (api, fake) = oauth::setup(db).await;
    let (_, session) = with_password(&api).await;
    let person = Person::new(&new_address());

    let answer = ask_to_link(&api, "github", &session, json!({})).await;
    assert_eq!(
        error(answer).await,
        (403, "reauthentication_required".into())
    );
    let wrong = json!({ "password": "not the password" });
    let answer = ask_to_link(&api, "github", &session, wrong.clone()).await;
    assert_eq!(error(answer).await, (400, "wrong_password".into()));

    // The address at the provider may differ: the logged-in owner says which one to add.
    let added = link(&api, &fake, "github", &person, &session, password()).await;
    assert_eq!(added.page(), "/app");
    assert_eq!(added.session, None, "a link starts no session");

    let answer = unlink(&api, "github", &session, json!({})).await;
    assert_eq!(
        error(answer).await,
        (403, "reauthentication_required".into())
    );
    let answer = unlink(&api, "github", &session, wrong).await;
    assert_eq!(error(answer).await, (400, "wrong_password".into()));
    assert_eq!(linked(&api, &session).await, ["github"]);
}

#[sqlx::test]
async fn an_account_without_a_password_needs_a_recent_login(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (person, session) = at_google(&api, &fake).await;
    let at_github = Person::new(&new_address());
    link(&api, &fake, "github", &at_github, &session, json!({})).await;
    age_sessions(&db).await;

    let answer = ask_to_link(&api, "github", &session, json!({})).await;
    assert_eq!(
        error(answer).await,
        (403, "reauthentication_required".into())
    );
    let answer = unlink(&api, "github", &session, json!({})).await;
    assert_eq!(
        error(answer).await,
        (403, "reauthentication_required".into())
    );

    let again = login(&api, &fake, "google", &person).await;
    let answer = unlink(&api, "github", again.session(), json!({})).await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn the_list_shows_the_login_methods(db: PgPool) {
    let (api, fake) = oauth::setup(db).await;
    let (_, session) = at_google(&api, &fake).await;

    let answer = api.get("/api/v1/auth/identities", &session).await;
    let body = support::json(answer).await;
    assert_eq!(body["password"], false);
    assert_eq!(body["identities"][0]["provider"], "google");
    assert!(
        body["identities"][0]["created_at"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    let (_, session) = with_password(&api).await;
    let answer = api.get("/api/v1/auth/identities", &session).await;
    let body = support::json(answer).await;
    assert_eq!(body, json!({ "password": true, "identities": [] }));
}

#[sqlx::test]
async fn a_link_counts_only_with_the_session_that_asked_for_it(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (email, session) = with_password(&api).await;
    let person = Person::new(&new_address());
    let next = json!({ "password": PASSWORD, "next": "/settings" });
    let begin = |body: Value| {
        let (api, fake, session, person) = (&api, &fake, &session, &person);
        async move {
            let trip = trip(ask_to_link(api, "github", session, body).await).await;
            let callback = fake.consent(&trip.authorize, person).await;
            (trip.cookie, callback)
        }
    };

    // Without the session cookie.
    let (cookie, callback) = begin(next.clone()).await;
    let arrival = arrive(&api, &callback, &[&cookie]).await;
    assert_eq!(arrival.page(), "/settings?error=not_logged_in");

    // With the cookie of another session of the same account.
    let second = api.login(&email, PASSWORD).await;
    let (cookie, callback) = begin(next.clone()).await;
    let arrival = arrive(&api, &callback, &[&cookie, &second]).await;
    assert_eq!(arrival.page(), "/settings?error=not_logged_in");

    // After a logout, also for somebody who kept the cookie.
    let (cookie, callback) = begin(next).await;
    api.request(Method::POST, "/api/v1/auth/logout", Some(&session), None)
        .await;
    let arrival = arrive(&api, &callback, &[&cookie, &session]).await;
    assert_eq!(arrival.page(), "/login?error=oauth_state_invalid");

    assert_eq!(count(&db, "identities").await, 0);
}

#[sqlx::test]
async fn one_provider_id_belongs_to_one_account(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (first_person, first) = at_google(&api, &fake).await;
    let (_, second) = with_password(&api).await;
    let settings = json!({ "password": PASSWORD, "next": "/settings?tab=personal" });

    let taken = link(
        &api,
        &fake,
        "google",
        &first_person,
        &second,
        settings.clone(),
    )
    .await;
    assert_eq!(
        taken.page(),
        "/settings?tab=personal&error=oauth_identity_taken"
    );
    assert!(linked(&api, &second).await.is_empty());

    // An account has one login of each provider.
    let another = Person::new(&new_address());
    let full = link(&api, &fake, "google", &another, &first, json!({})).await;
    assert_eq!(full.error().as_deref(), Some("oauth_provider_linked"));
    // To add the same one again changes nothing.
    let again = link(&api, &fake, "google", &first_person, &first, json!({})).await;
    assert_eq!(again.page(), "/app");
    assert_eq!(count(&db, "identities").await, 1);
}

#[sqlx::test]
async fn an_unverified_address_cannot_be_linked(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (_, session) = with_password(&api).await;

    for provider in oauth::PROVIDERS {
        let person = Person::unverified(&new_address());
        let arrival = link(&api, &fake, provider, &person, &session, password()).await;
        assert_eq!(arrival.error().as_deref(), Some("oauth_email_unverified"));
    }
    assert_eq!(count(&db, "identities").await, 0);
}

#[sqlx::test]
async fn an_unlinked_provider_opens_nothing_and_other_sessions_end(db: PgPool) {
    let (api, fake) = oauth::setup(db).await;
    let (email, session) = with_password(&api).await;
    let person = Person::new(&email);
    link(&api, &fake, "google", &person, &session, password()).await;
    let through_google = login(&api, &fake, "google", &person).await;

    let answer = unlink(&api, "google", &session, password()).await;

    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    assert!(api.is_logged_in(&session).await);
    assert!(!api.is_logged_in(through_google.session()).await);
    let after = login(&api, &fake, "google", &person).await;
    assert_eq!(after.error().as_deref(), Some("oauth_account_exists"));
    let answer = unlink(&api, "google", &session, password()).await;
    assert_eq!(error(answer).await, (404, "not_found".into()));
}

#[sqlx::test]
async fn the_last_login_method_cannot_be_removed(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (person, session) = at_google(&api, &fake).await;

    let answer = unlink(&api, "google", &session, json!({})).await;
    assert_eq!(error(answer).await, (409, "last_login_method".into()));

    let at_github = Person::new(&new_address());
    link(&api, &fake, "github", &at_github, &session, json!({})).await;
    let answer = unlink(&api, "google", &session, json!({})).await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    let answer = unlink(&api, "github", &session, json!({})).await;
    assert_eq!(error(answer).await, (409, "last_login_method".into()));
    assert_eq!(linked(&api, &session).await, ["github"]);
    // The address was never a login method: the provider ID is.
    let back = login(&api, &fake, "google", &person).await;
    assert_eq!(back.error().as_deref(), Some("oauth_account_exists"));

    // A password is a method too, so the provider can go.
    let (_, session) = with_password(&api).await;
    let other = Person::new(&new_address());
    link(&api, &fake, "google", &other, &session, password()).await;
    let answer = unlink(&api, "google", &session, password()).await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn a_provider_that_is_switched_off_is_no_way_in(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (_, session) = at_google(&api, &fake).await;
    let at_github = Person::new(&new_address());
    link(&api, &fake, "github", &at_github, &session, json!({})).await;

    // The same database, with GitHub no longer set up.
    let only_google = support::config(&oauth::CLIENTS[..2]);
    let without = Api::with(data2dash_server::state::AppState::new(db, only_google));

    let answer = unlink(&without, "google", &session, json!({})).await;
    assert_eq!(error(answer).await, (409, "last_login_method".into()));
    let answer = unlink(&without, "github", &session, json!({})).await;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
}

/// Waits until `requests` requests wait for a lock in this database.
async fn wait_for_locks(db: &PgPool, requests: i64) {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(db)
        .await
        .unwrap();
        if waiting >= requests {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the requests do not wait for the account");
}

#[sqlx::test]
async fn two_requests_at_once_cannot_remove_both_methods(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let (_, session) = at_google(&api, &fake).await;
    let user = account_id(&api, &session).await;
    let at_github = Person::new(&new_address());
    link(&api, &fake, "github", &at_github, &session, json!({})).await;

    // Both requests wait here, then run one right after the other.
    let mut hold = db.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM users WHERE id = $1::uuid FOR UPDATE")
        .bind(&user)
        .execute(&mut *hold)
        .await
        .unwrap();
    let release = async {
        wait_for_locks(&db, 2).await;
        hold.commit().await.unwrap();
    };
    let (google, github, ()) = tokio::join!(
        unlink(&api, "google", &session, json!({})),
        unlink(&api, "github", &session, json!({})),
        release,
    );

    let mut statuses = [google.status(), github.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::CONFLICT]);
    assert_eq!(count(&db, "identities").await, 1);
}
