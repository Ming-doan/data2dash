//! The session cookie, the logged-in user of a request, and the end of sessions.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use axum::{
    extract::{FromRequestParts, Request},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{self, COOKIE, SET_COOKIE},
        request::Parts,
    },
    middleware::Next,
    response::{AppendHeaders, Response},
};
use sqlx::PgExecutor;
use tokio::{sync::broadcast, time::sleep};
use uuid::Uuid;

use super::{
    queries::{self, NewSession},
    settings::{LanguagePreference, ThemePreference},
    token,
};
use crate::{config::Config, error::ApiError, state::AppState};

const LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A session is renewed at most this often, to spare a write on every request.
const RENEW_AFTER: Duration = Duration::from_secs(60 * 60);
/// How often an open connection looks for an end that nobody announced.
const RECHECK: Duration = Duration::from_secs(25);
/// Enough to tell one browser from another in the list of sessions.
const USER_AGENT_CHARACTERS: usize = 200;

/// The logged-in user. A handler that takes it refuses everybody else with 401.
#[derive(Clone)]
pub struct CurrentUser {
    pub id: Uuid,
    pub email: String,
    pub display_name: Option<String>,
    pub language: Option<LanguagePreference>,
    pub theme: Option<ThemePreference>,
    pub session_id: Uuid,
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        // The router has looked already, on every route behind the login.
        if let Some(user) = parts.extensions.get::<Self>() {
            return Ok(user.clone());
        }
        let refuse = || ApiError::new(StatusCode::UNAUTHORIZED, "not_logged_in");
        let token = token_from(&parts.headers, &state.config).ok_or_else(refuse)?;
        let session =
            queries::find_session(&state.db, &token::hash(token), RENEW_AFTER.as_secs_f64())
                .await?
                .ok_or_else(refuse)?;

        if session.stale {
            queries::renew_session(&state.db, session.id, LIFETIME.as_secs_f64()).await?;
            // The browser has to keep the cookie as long as the server keeps the session.
            if let Some(renewal) = parts.extensions.get::<Renewal>() {
                let _ = renewal.0.set(set_cookie(&state.config, token));
            }
        }
        let user = Self {
            id: session.user_id,
            email: session.email,
            display_name: session.display_name,
            language: session
                .language
                .as_deref()
                .and_then(LanguagePreference::from_db),
            theme: session.theme.as_deref().and_then(ThemePreference::from_db),
            session_id: session.id,
        };
        parts.extensions.insert(user.clone());
        Ok(user)
    }
}

const SESSION_COOKIE: &str = "d2d_session";

/// The `__Host-` prefix stops other hosts of a domain from planting a cookie. Browsers refuse it
/// on plain `http://localhost`, where they still accept a `Secure` cookie.
fn cookie_prefix(config: &Config) -> &'static str {
    if config.is_https() { "__Host-" } else { "" }
}

pub(super) fn cookie(config: &Config, name: &str, value: &str, max_age: u64) -> HeaderValue {
    let prefix = cookie_prefix(config);
    let cookie = format!(
        "{prefix}{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; Secure; SameSite=Lax"
    );
    let mut cookie = HeaderValue::from_str(&cookie).expect("a token is plain text");
    cookie.set_sensitive(true);
    cookie
}

fn set_cookie(config: &Config, token: &str) -> HeaderValue {
    cookie(config, SESSION_COOKIE, token, LIFETIME.as_secs())
}

pub fn clear_cookie(config: &Config) -> HeaderValue {
    cookie(config, SESSION_COOKIE, "", 0)
}

/// The part of an answer that sets or clears the cookie.
pub type SetCookie = AppendHeaders<[(header::HeaderName, HeaderValue); 1]>;

pub fn with_cookie(cookie: HeaderValue) -> SetCookie {
    AppendHeaders([(header::SET_COOKIE, cookie)])
}

/// What the person showed to get a session.
pub enum Proof<'a> {
    /// The hash that the password was checked against.
    Password(&'a str),
    /// A login at a provider.
    Identity { provider: &'a str, subject: &'a str },
}

/// Starts a session and returns what sets its cookie, unless the proof no longer holds: the
/// password changed, or the provider was unlinked.
pub async fn start(
    db: impl PgExecutor<'_>,
    config: &Config,
    headers: &HeaderMap,
    user_id: Uuid,
    proof: Proof<'_>,
) -> Result<Option<SetCookie>, sqlx::Error> {
    let token = token::generate();
    let user_agent: String = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .chars()
        .take(USER_AGENT_CHARACTERS)
        .collect();
    let new_session = NewSession {
        user_id,
        token_hash: &token::hash(&token),
        user_agent: &user_agent,
        lifetime_seconds: LIFETIME.as_secs_f64(),
    };
    let started = match proof {
        Proof::Password(hash) => queries::create_session(db, new_session, hash).await?,
        Proof::Identity { provider, subject } => {
            queries::create_identity_session(db, new_session, provider, subject).await?
        }
    };
    Ok(started.then(|| with_cookie(set_cookie(config, &token))))
}

pub fn token_from<'a>(headers: &'a HeaderMap, config: &Config) -> Option<&'a str> {
    read_cookie(headers, config, SESSION_COOKIE)
}

pub(super) fn read_cookie<'a>(
    headers: &'a HeaderMap,
    config: &Config,
    wanted: &str,
) -> Option<&'a str> {
    let prefix = cookie_prefix(config);
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(name, value)| (name.strip_prefix(prefix) == Some(wanted)).then_some(value))
}

#[derive(Clone, Default)]
struct Renewal(Arc<OnceLock<HeaderValue>>);

/// Sends the cookie again with the answer to a request that renewed its session.
pub async fn renew_cookie(mut request: Request, next: Next) -> Response {
    let renewal = Renewal::default();
    request.extensions_mut().insert(renewal.clone());
    let mut response = next.run(request).await;
    // A handler that sets or clears the cookie knows better.
    if let Some(cookie) = renewal.0.get()
        && !response.headers().contains_key(SET_COOKIE)
    {
        response.headers_mut().insert(SET_COOKIE, cookie.clone());
    }
    response
}

/// Tells open connections which sessions ended. One server process holds all of them.
#[derive(Clone)]
pub struct SessionEnds(broadcast::Sender<Uuid>);

impl SessionEnds {
    pub fn new() -> Self {
        Self(broadcast::Sender::new(256))
    }

    pub fn announce(&self, sessions: impl IntoIterator<Item = Uuid>) {
        for session in sessions {
            // Nobody listening is fine.
            let _ = self.0.send(session);
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<Uuid> {
        self.0.subscribe()
    }
}

/// Returns when the session ends, by logout, removal or expiry. A connection that was opened for
/// a session has to close then.
pub async fn session_ended(state: AppState, session_id: Uuid) {
    // Before the first look, so that no end falls between the two.
    let mut ends = state.accounts.session_ends.subscribe();
    loop {
        let wait = match queries::session_seconds_left(&state.db, session_id).await {
            Ok(Some(left)) => RECHECK.min(Duration::from_secs_f64(left.max(0.0))),
            Ok(None) => return,
            // A database that is down ends no session.
            Err(error) => {
                tracing::warn!(%error, "could not check a session");
                RECHECK
            }
        };
        let timer = sleep(wait);
        tokio::pin!(timer);
        loop {
            tokio::select! {
                () = &mut timer => break,
                end = ends.recv() => match end {
                    Ok(ended) if ended == session_id => return,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }
}
