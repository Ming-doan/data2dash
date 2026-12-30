//! Accounts with email and password or a login at a provider, and their sessions. The server
//! README lists the routes.

mod address;
mod capped_store;
mod config;
mod confirm;
mod limits;
mod login;
mod messages;
mod oauth;
mod password;
mod queries;
mod recovery;
mod registration;
mod session;
mod sessions;
mod settings;
mod token;

use std::time::Duration;

use utoipa_axum::{router::OpenApiRouter, routes};

pub(crate) use address::normalize as normalize_email;
pub(crate) use capped_store::CappedStore;
pub use config::Signup;
pub(crate) use oauth::answer as oauth_answer;
pub use oauth::{Client as OauthClient, OauthClients};
pub use session::{CurrentUser, SetCookie, renew_cookie, session_ended};
pub(crate) use session::{cookie as build_cookie, read_cookie, with_cookie};
pub(crate) use token::{generate as generate_token, hash as hash_token, hex as hex_token};

use self::{limits::Limits, oauth::Gateway, password::Passwords, session::SessionEnds};
use crate::{http::rate_limit, state::AppState};

/// Each visitor address may try this many passwords and links at once, then one every six
/// seconds.
const BURST: u32 = 20;
const REPLENISH: Duration = Duration::from_secs(6);

/// What the account routes share.
#[derive(Clone)]
pub struct Accounts {
    passwords: Passwords,
    limits: Limits,
    session_ends: SessionEnds,
    providers: Gateway,
}

impl Accounts {
    /// `password_hashes` is how many passwords are hashed at the same time.
    pub fn new(password_hashes: usize) -> Self {
        Self {
            passwords: Passwords::new(password_hashes),
            limits: Limits::new(),
            session_ends: SessionEnds::new(),
            providers: Gateway::new(),
        }
    }

    /// Sends logins to a fake provider at `base` instead of Google and GitHub.
    #[cfg(feature = "fake-providers")]
    pub fn use_providers_at(&mut self, base: &str) {
        self.providers.use_base(base);
    }
}

/// The routes of a visitor who is not logged in.
pub fn public_routes() -> OpenApiRouter<AppState> {
    // These take a password, a link or an address, so a stranger could guess or send email.
    let guessable = OpenApiRouter::new()
        .routes(routes!(registration::register))
        .routes(routes!(registration::verify_email))
        .routes(routes!(registration::resend_confirmation))
        .routes(routes!(login::login))
        .routes(routes!(recovery::forgot_password))
        .routes(routes!(recovery::reset_password))
        .routes(routes!(oauth::login::start_login))
        .layer(rate_limit::per_client(REPLENISH, BURST));

    // A logout without a session still clears the cookie. A provider sends the browser back
    // without one: the callback checks the `state` itself.
    OpenApiRouter::new()
        .routes(routes!(login::logout))
        .routes(routes!(oauth::login::list_providers))
        .routes(routes!(oauth::callback::callback))
        .merge(guessable)
}

/// The routes that need a login.
pub fn routes() -> OpenApiRouter<AppState> {
    let guessable = OpenApiRouter::new()
        .routes(routes!(recovery::change_password))
        .routes(routes!(settings::delete_account))
        .routes(routes!(oauth::identities::link_provider))
        .routes(routes!(oauth::identities::unlink_provider))
        .layer(rate_limit::per_client(REPLENISH, BURST));

    OpenApiRouter::new()
        .routes(routes!(login::me, settings::update_me))
        .routes(routes!(settings::deletion_preview))
        .routes(routes!(
            sessions::list_sessions,
            sessions::end_other_sessions
        ))
        .routes(routes!(sessions::end_session))
        .routes(routes!(oauth::identities::list_identities))
        .merge(guessable)
}
