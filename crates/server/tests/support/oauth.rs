//! A browser that goes to the fake provider and back.

use axum::{
    body::Body,
    http::{Method, Response, StatusCode, header},
};
use data2dash_server::state::AppState;
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;

use super::{
    PUBLIC_URL,
    accounts::Api,
    provider::{CLIENT_ID, CLIENT_SECRET, FakeProvider, Person},
};

pub const PROVIDERS: [&str; 2] = ["google", "github"];

pub const CLIENTS: [(&str, &str); 4] = [
    ("D2D_GOOGLE_CLIENT_ID", CLIENT_ID),
    ("D2D_GOOGLE_CLIENT_SECRET", CLIENT_SECRET),
    ("D2D_GITHUB_CLIENT_ID", CLIENT_ID),
    ("D2D_GITHUB_CLIENT_SECRET", CLIENT_SECRET),
];

/// A server whose logins go to `fake`, with both providers set up.
pub fn api(db: PgPool, fake: &FakeProvider, extra: &[(&str, &str)]) -> Api {
    let mut variables = extra.to_vec();
    variables.extend(CLIENTS);
    let mut state = AppState::new(db, super::config(&variables));
    state.accounts.use_providers_at(&fake.url);
    Api::with(state)
}

pub async fn setup(db: PgPool) -> (Api, FakeProvider) {
    let fake = FakeProvider::start().await;
    let api = api(db, &fake, &[]);
    (api, fake)
}

/// A browser on its way to the provider.
pub struct Trip {
    /// The cookie that ties the trip to this browser.
    pub cookie: String,
    pub authorize: String,
}

/// Where the callback left the browser.
pub struct Arrival {
    pub location: Url,
    /// The cookie of a new session.
    pub session: Option<String>,
}

impl Arrival {
    /// The page, without our origin.
    pub fn page(&self) -> String {
        let query = self.location.query().map(|query| format!("?{query}"));
        format!("{}{}", self.location.path(), query.unwrap_or_default())
    }

    pub fn error(&self) -> Option<String> {
        let mut pairs = self.location.query_pairs();
        pairs
            .find(|(name, _)| name == "error")
            .map(|(_, code)| code.into_owned())
    }

    pub fn session(&self) -> &str {
        self.session.as_deref().expect("a new session")
    }
}

fn cookies(response: &Response<Body>) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|cookie| {
            let cookie = cookie.to_str().unwrap();
            cookie.split(';').next().unwrap().to_owned()
        })
        .collect()
}

/// The trip of an answer to a request that starts one.
pub async fn trip(answer: Response<Body>) -> Trip {
    assert_eq!(answer.status(), StatusCode::OK);
    let cookie = cookies(&answer).remove(0);
    let body = super::json(answer).await;
    Trip {
        cookie,
        authorize: body["url"].as_str().unwrap().to_owned(),
    }
}

pub async fn start(api: &Api, provider: &str, body: Value) -> Trip {
    let path = format!("/api/v1/auth/oauth/{provider}/start");
    trip(api.post(&path, body).await).await
}

/// Asks to link a provider, as the account of `session`.
pub async fn ask_to_link(api: &Api, provider: &str, session: &str, body: Value) -> Response<Body> {
    let path = format!("/api/v1/auth/identities/{provider}/link");
    api.request(Method::POST, &path, Some(session), Some(body))
        .await
}

pub async fn unlink(api: &Api, provider: &str, session: &str, body: Value) -> Response<Body> {
    let path = format!("/api/v1/auth/identities/{provider}/unlink");
    api.request(Method::POST, &path, Some(session), Some(body))
        .await
}

/// The callback, as the browser opens it: with its cookies and without `Origin`.
pub async fn arrive(api: &Api, callback: &Url, cookies_sent: &[&str]) -> Arrival {
    let path = &callback[url::Position::BeforePath..];
    let answer = api.navigate(path, &cookies_sent.join("; ")).await;
    assert_eq!(answer.status(), StatusCode::SEE_OTHER);
    let location = answer.headers()[header::LOCATION].to_str().unwrap();
    Arrival {
        location: location.parse().unwrap(),
        session: cookies(&answer)
            .into_iter()
            .find(|cookie| cookie.contains("d2d_session=") && !cookie.ends_with('=')),
    }
}

/// The whole way of a login or a registration.
pub async fn login(api: &Api, fake: &FakeProvider, provider: &str, person: &Person) -> Arrival {
    let trip = start(api, provider, json!({})).await;
    let callback = fake.consent(&trip.authorize, person).await;
    arrive(api, &callback, &[&trip.cookie]).await
}

/// The whole way of adding a provider to the account of `session`.
pub async fn link(
    api: &Api,
    fake: &FakeProvider,
    provider: &str,
    person: &Person,
    session: &str,
    body: Value,
) -> Arrival {
    let trip = trip(ask_to_link(api, provider, session, body).await).await;
    let callback = fake.consent(&trip.authorize, person).await;
    arrive(api, &callback, &[&trip.cookie, session]).await
}

/// The ID of the account of a session.
pub async fn account_id(api: &Api, session: &str) -> String {
    let answer = api.get("/api/v1/auth/me", session).await;
    assert_eq!(answer.status(), StatusCode::OK);
    super::json(answer).await["id"].as_str().unwrap().to_owned()
}

pub async fn count(db: &PgPool, table: &str) -> i64 {
    let query = format!("SELECT count(*) FROM {table}");
    sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .fetch_one(db)
        .await
        .unwrap()
}

/// The linked providers of the account of `session`.
pub async fn linked(api: &Api, session: &str) -> Vec<String> {
    let answer = api.get("/api/v1/auth/identities", session).await;
    assert_eq!(answer.status(), StatusCode::OK);
    let body = super::json(answer).await;
    let identities = body["identities"].as_array().unwrap();
    identities
        .iter()
        .map(|identity| identity["provider"].as_str().unwrap().to_owned())
        .collect()
}

/// The address of a page of the web app.
pub fn ours(page: &str) -> String {
    format!("{PUBLIC_URL}{page}")
}
