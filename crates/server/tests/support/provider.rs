//! A provider that stands in for Google and GitHub: the authorization page, the token endpoint
//! and the profile endpoints. It is strict where they are: the client, the callback address,
//! PKCE, and a code that works once.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use oauth2::{PkceCodeChallenge, PkceCodeVerifier};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

pub const CLIENT_ID: &str = "fake-client-id";
pub const CLIENT_SECRET: &str = "fake-client-secret";

#[derive(Clone)]
pub struct Address {
    pub email: String,
    pub primary: bool,
    pub verified: bool,
}

/// Somebody with an account at the provider.
#[derive(Clone)]
pub struct Person {
    pub id: u64,
    pub addresses: Vec<Address>,
    /// What the GitHub profile shows to everybody.
    pub public_email: Option<String>,
}

impl Person {
    /// With one verified primary address.
    pub fn new(email: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1000);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            addresses: vec![Address {
                email: email.into(),
                primary: true,
                verified: true,
            }],
            public_email: None,
        }
    }

    pub fn unverified(email: &str) -> Self {
        let mut person = Self::new(email);
        person.addresses[0].verified = false;
        person
    }

    fn primary(&self) -> Option<&Address> {
        self.addresses.iter().find(|address| address.primary)
    }
}

struct Grant {
    provider: String,
    challenge: String,
    redirect_uri: String,
    person: Person,
}

#[derive(Default)]
struct Inner {
    codes: HashMap<String, Grant>,
    tokens: HashMap<String, (String, Person)>,
    token_requests: usize,
    /// Every code, verifier and token that passed, none of which may reach a log.
    secrets: Vec<String>,
    profile_is_down: bool,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Inner>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }
}

pub struct FakeProvider {
    pub url: String,
    shared: Shared,
}

impl FakeProvider {
    pub async fn start() -> Self {
        let shared = Shared::default();
        let app = Router::new()
            .route("/{provider}/authorize", get(authorize))
            .route("/{provider}/token", post(token))
            .route("/google/userinfo", get(google_user))
            .route("/github/user", get(github_user))
            .route("/github/user/emails", get(github_emails))
            .with_state(shared.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { url, shared }
    }

    /// Opens the authorization page as `person`, who agrees, and returns the address that the
    /// browser is sent back to.
    pub async fn consent(&self, authorize: &str, person: &Person) -> Url {
        let back = browser()
            .get(authorize)
            .query(&[("fake_person", self.remember(person))])
            .send()
            .await
            .unwrap();
        assert_eq!(
            back.status().as_u16(),
            303,
            "{}",
            back.text().await.unwrap()
        );
        back.headers()["location"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// The person who is logged in at the provider when the page opens.
    fn remember(&self, person: &Person) -> String {
        let id = Uuid::now_v7().simple().to_string();
        let mut inner = self.shared.lock();
        let grant = Grant {
            provider: String::new(),
            challenge: String::new(),
            redirect_uri: String::new(),
            person: person.clone(),
        };
        inner.codes.insert(id.clone(), grant);
        id
    }

    pub fn token_requests(&self) -> usize {
        self.shared.lock().token_requests
    }

    pub fn secrets(&self) -> Vec<String> {
        self.shared.lock().secrets.clone()
    }

    pub fn break_profile(&self) {
        self.shared.lock().profile_is_down = true;
    }
}

fn browser() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn authorize(
    State(shared): State<Shared>,
    Path(provider): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let expected = [
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
    ];
    for (name, value) in expected {
        if query.get(name).map(String::as_str) != Some(value) {
            return (StatusCode::BAD_REQUEST, format!("wrong {name}")).into_response();
        }
    }
    let mut inner = shared.lock();
    let person = inner.codes.remove(&query["fake_person"]).unwrap().person;
    let code = Uuid::now_v7().simple().to_string();
    inner.secrets.push(code.clone());
    let grant = Grant {
        provider,
        challenge: query["code_challenge"].clone(),
        redirect_uri: query["redirect_uri"].clone(),
        person,
    };
    inner.codes.insert(code.clone(), grant);

    let mut back: Url = query["redirect_uri"].parse().unwrap();
    // Providers add parameters of their own, such as `iss` and `scope`.
    back.query_pairs_mut()
        .append_pair("iss", "https://provider.example.com")
        .append_pair("scope", "email profile")
        .append_pair("code", &code)
        .append_pair("state", &query["state"]);
    Redirect::to(back.as_str()).into_response()
}

async fn token(
    State(shared): State<Shared>,
    Path(provider): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let mut inner = shared.lock();
    inner.token_requests += 1;
    let grant = form.get("code").and_then(|code| inner.codes.remove(code));
    let is = |name: &str, value: &str| form.get(name).map(String::as_str) == Some(value);
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    inner.secrets.push(verifier.clone());
    let grant = grant.filter(|grant| {
        let challenge = (43..=128).contains(&verifier.len()).then(|| {
            PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(verifier.clone()))
        });
        grant.provider == provider
            && is("grant_type", "authorization_code")
            && is("client_id", CLIENT_ID)
            && is("client_secret", CLIENT_SECRET)
            && is("redirect_uri", &grant.redirect_uri)
            && challenge.is_some_and(|challenge| challenge.as_str() == grant.challenge)
    });
    let Some(grant) = grant else {
        // GitHub refuses with status 200, Google with 400.
        let status = match provider.as_str() {
            "github" => StatusCode::OK,
            _ => StatusCode::BAD_REQUEST,
        };
        return (status, Json(json!({ "error": "invalid_grant" }))).into_response();
    };
    let token = format!("access-{}", Uuid::now_v7().simple());
    inner.secrets.push(token.clone());
    inner.tokens.insert(token.clone(), (provider, grant.person));
    Json(json!({ "access_token": token, "token_type": "bearer", "expires_in": 3600 }))
        .into_response()
}

fn signed_in(shared: &Shared, provider: &str, headers: &HeaderMap) -> Result<Person, StatusCode> {
    // GitHub refuses a request without a `User-Agent`.
    if !headers.contains_key(header::USER_AGENT) {
        return Err(StatusCode::FORBIDDEN);
    }
    let inner = shared.lock();
    if inner.profile_is_down {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
        .and_then(|token| inner.tokens.get(token))
        .filter(|(issuer, _)| issuer == provider)
        .map(|(_, person)| person.clone())
        .ok_or(StatusCode::UNAUTHORIZED)
}

async fn google_user(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let person = signed_in(&shared, "google", &headers)?;
    let address = person.primary();
    Ok(Json(json!({
        "sub": person.id.to_string(),
        "email": address.map(|address| &address.email),
        "email_verified": address.is_some_and(|address| address.verified),
    })))
}

async fn github_user(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let person = signed_in(&shared, "github", &headers)?;
    Ok(Json(json!({
        "id": person.id,
        "login": "somebody",
        "email": person.public_email,
    })))
}

async fn github_emails(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let person = signed_in(&shared, "github", &headers)?;
    let addresses: Vec<Value> = person
        .addresses
        .iter()
        .map(|address| {
            json!({
                "email": address.email,
                "primary": address.primary,
                "verified": address.verified,
                "visibility": null,
            })
        })
        .collect();
    Ok(Json(addresses.into()))
}
