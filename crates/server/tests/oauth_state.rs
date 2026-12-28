//! The way to a provider and back: the `state`, PKCE, the next page and the failures.

mod support;

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use support::{
    accounts::{Api, error, new_address},
    oauth::{self, PROVIDERS, arrive, count, ours, start},
    provider::Person,
};
use url::Url;

const REFUSED: &str = "/login?error=oauth_state_invalid";

/// The same callback with another `state`, or none.
fn with_state(callback: &Url, state: Option<&str>) -> Url {
    let mut changed = callback.clone();
    let others: Vec<(String, String)> = callback
        .query_pairs()
        .into_owned()
        .filter(|(name, _)| name != "state")
        .collect();
    changed.query_pairs_mut().clear().extend_pairs(others);
    if let Some(state) = state {
        changed.query_pairs_mut().append_pair("state", state);
    }
    changed
}

fn value_of(url: &str, name: &str) -> String {
    let url: Url = url.parse().unwrap();
    let mut pairs = url.query_pairs();
    let found = pairs.find(|(key, _)| key == name);
    found
        .unwrap_or_else(|| panic!("no {name} in {url}"))
        .1
        .into_owned()
}

#[sqlx::test]
async fn a_state_works_once(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;

    for provider in PROVIDERS {
        let trip = start(&api, provider, json!({})).await;
        let person = Person::new(&new_address());
        let callback = fake.consent(&trip.authorize, &person).await;
        arrive(&api, &callback, &[&trip.cookie]).await.session();
        let asked = fake.token_requests();

        let replayed = arrive(&api, &callback, &[&trip.cookie]).await;

        assert_eq!(replayed.page(), REFUSED);
        assert_eq!(replayed.session, None);
        assert_eq!(fake.token_requests(), asked, "nothing went to the provider");
    }
    assert_eq!(count(&db, "sessions").await, 2);
}

#[sqlx::test]
async fn a_changed_or_foreign_state_is_refused_before_anything_else(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let trip = start(&api, "google", json!({})).await;
    let person = Person::new(&new_address());
    let callback = fake.consent(&trip.authorize, &person).await;
    let state = value_of(&trip.authorize, "state");
    let other_browser = start(&api, "google", json!({})).await;

    let mut two_states = callback.clone();
    two_states.query_pairs_mut().append_pair("state", &state);
    let at_github: Url = callback
        .as_str()
        .replace("/google/", "/github/")
        .parse()
        .unwrap();
    let provider_error = with_state(
        &ours("/api/auth/google/callback?error=x").parse().unwrap(),
        None,
    );
    let attempts = [
        (
            "a changed state",
            with_state(&callback, Some(&"0".repeat(64))),
            trip.cookie.as_str(),
        ),
        ("no state", with_state(&callback, None), &trip.cookie),
        ("two states", two_states, &trip.cookie),
        ("no cookie", callback.clone(), ""),
        ("another browser", callback.clone(), &other_browser.cookie),
        ("another provider", at_github, &trip.cookie),
        // Without a `state`, not even the error of the provider is read.
        ("an error without state", provider_error, &trip.cookie),
    ];
    for (what, address, cookie) in attempts {
        let arrival = arrive(&api, &address, &[cookie]).await;

        assert_eq!(arrival.page(), REFUSED, "{what}");
        assert_eq!(arrival.session, None, "{what}");
    }
    assert_eq!(fake.token_requests(), 0);
    assert_eq!(count(&db, "users").await, 0);

    // None of this stopped the login that was on its way.
    arrive(&api, &callback, &[&trip.cookie]).await.session();
}

#[sqlx::test]
async fn a_state_expires(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let trip = start(&api, "github", json!({})).await;
    let person = Person::new(&new_address());
    let callback = fake.consent(&trip.authorize, &person).await;
    let lifetime: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - now())::float8 FROM oauth_flows",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!((590.0..=600.0).contains(&lifetime), "{lifetime}");

    sqlx::query("UPDATE oauth_flows SET expires_at = now()")
        .execute(&db)
        .await
        .unwrap();

    let arrival = arrive(&api, &callback, &[&trip.cookie]).await;
    assert_eq!(arrival.page(), REFUSED);
    assert_eq!(fake.token_requests(), 0);
    // The next start forgets it.
    start(&api, "github", json!({})).await;
    assert_eq!(count(&db, "oauth_flows").await, 1);
}

#[sqlx::test]
async fn of_two_callbacks_at_once_only_one_logs_in(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let trip = start(&api, "google", json!({})).await;
    let person = Person::new(&new_address());
    let callback = fake.consent(&trip.authorize, &person).await;

    let cookies = [trip.cookie.as_str()];
    let (first, second) = tokio::join!(
        arrive(&api, &callback, &cookies),
        arrive(&api, &callback, &cookies),
    );

    let sessions = [first.session, second.session];
    assert_eq!(sessions.iter().flatten().count(), 1);
    assert_eq!(fake.token_requests(), 1);
}

#[sqlx::test]
async fn the_code_is_tied_to_the_browser_with_pkce(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;

    for provider in PROVIDERS {
        let trip = start(&api, provider, json!({})).await;
        assert_eq!(value_of(&trip.authorize, "code_challenge_method"), "S256");
        assert_eq!(value_of(&trip.authorize, "code_challenge").len(), 43);
        let person = Person::new(&new_address());
        let callback = fake.consent(&trip.authorize, &person).await;
        // With another verifier than the one of the challenge, the provider refuses the code.
        sqlx::query("UPDATE oauth_flows SET pkce_verifier = repeat('a', 43)")
            .execute(&db)
            .await
            .unwrap();

        let arrival = arrive(&api, &callback, &[&trip.cookie]).await;

        assert_eq!(arrival.page(), "/login?error=oauth_failed");
        assert_eq!(arrival.session, None);
    }
    assert_eq!(count(&db, "users").await, 0);
}

#[sqlx::test]
async fn the_address_asks_the_provider_for_what_is_needed_and_no_more(db: PgPool) {
    let (api, _fake) = oauth::setup(db).await;

    for (provider, scope) in [
        ("google", "openid email profile"),
        ("github", "read:user user:email"),
    ] {
        let trip = start(&api, provider, json!({})).await;
        assert_eq!(value_of(&trip.authorize, "scope"), scope);
        assert_eq!(
            value_of(&trip.authorize, "redirect_uri"),
            ours(&format!("/api/auth/{provider}/callback"))
        );
    }
}

#[sqlx::test]
async fn the_next_page_is_always_one_of_our_own(db: PgPool) {
    let (api, fake) = oauth::setup(db).await;
    let person = Person::new(&new_address());
    let open = |next: &'static str| {
        let (api, fake, person) = (&api, &fake, &person);
        async move {
            let trip = start(api, "google", json!({ "next": next })).await;
            let callback = fake.consent(&trip.authorize, person).await;
            arrive(api, &callback, &[&trip.cookie]).await.location
        }
    };

    assert_eq!(open("/a?b=1#c").await.as_str(), ours("/a?b=1#c"));
    // These would lead to another site, if they stood alone.
    for next in [
        "//evil.example.com/x",
        "/\\evil.example.com",
        "/@evil.example.com",
    ] {
        let location = open(next).await;
        assert_eq!(location.host_str(), Some("data.example.com"), "{next}");
    }
    for next in [
        "https://evil.example.com",
        "evil.example.com",
        "@evil.example.com",
    ] {
        let body = json!({ "next": next });
        let answer = api.post("/api/v1/auth/oauth/google/start", body).await;
        assert_eq!(
            error(answer).await,
            (400, "invalid_request".into()),
            "{next}"
        );
    }
}

#[sqlx::test]
async fn a_failure_comes_back_as_a_code_and_never_as_text_of_the_provider(db: PgPool) {
    let (api, fake) = oauth::setup(db.clone()).await;
    let person = Person::new(&new_address());

    for provider in PROVIDERS {
        for (returned, code) in [
            ("error=access_denied", "oauth_cancelled"),
            ("error=%3Cscript%3Etext+of+a+provider", "oauth_failed"),
            ("code=unknown-code", "oauth_failed"),
            ("", "oauth_failed"),
        ] {
            let trip = start(&api, provider, json!({})).await;
            let state = value_of(&trip.authorize, "state");
            let address = ours(&format!(
                "/api/auth/{provider}/callback?state={state}&{returned}&error_description=text"
            ));

            let arrival = arrive(&api, &address.parse().unwrap(), &[&trip.cookie]).await;

            let expected = ours(&format!("/login?error={code}"));
            assert_eq!(arrival.location.as_str(), expected, "{provider} {returned}");
        }
    }

    fake.break_profile();
    for provider in PROVIDERS {
        let arrival = oauth::login(&api, &fake, provider, &person).await;
        assert_eq!(arrival.page(), "/login?error=oauth_failed");
    }
    assert_eq!(count(&db, "users").await, 0);
}

#[sqlx::test]
async fn another_site_cannot_start_a_login_or_a_link(db: PgPool) {
    let api = Api::new(db);

    for path in [
        "/api/v1/auth/oauth/google/start",
        "/api/v1/auth/identities/google/link",
        "/api/v1/auth/identities/google/unlink",
    ] {
        let request = axum::http::Request::post(path)
            .header("origin", "https://evil.example.com")
            .header("content-type", "application/json")
            .body("{}".into())
            .unwrap();

        let answer = support::send(&api.app, "198.51.100.3", request).await;

        assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{path}");
    }
}
