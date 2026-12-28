//! Accounts with email and password, and their sessions. The server README lists the routes.

mod address;
mod capped_store;
mod config;
mod limits;
mod login;
mod messages;
mod password;
mod queries;
mod recovery;
mod registration;
mod session;
mod sessions;
mod token;

use std::time::Duration;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use config::Signup;
pub use session::{CurrentUser, renew_cookie, session_ended};

use self::{limits::Limits, password::Passwords, session::SessionEnds};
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
}

impl Accounts {
    /// `password_hashes` is how many passwords are hashed at the same time.
    pub fn new(password_hashes: usize) -> Self {
        Self {
            passwords: Passwords::new(password_hashes),
            limits: Limits::new(),
            session_ends: SessionEnds::new(),
        }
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
        .layer(rate_limit::per_client(REPLENISH, BURST));

    // A logout without a session still clears the cookie.
    OpenApiRouter::new()
        .routes(routes!(login::logout))
        .merge(guessable)
}

/// The routes that need a login.
pub fn routes() -> OpenApiRouter<AppState> {
    let guessable = OpenApiRouter::new()
        .routes(routes!(recovery::change_password))
        .layer(rate_limit::per_client(REPLENISH, BURST));

    OpenApiRouter::new()
        .routes(routes!(login::me))
        .routes(routes!(
            sessions::list_sessions,
            sessions::end_other_sessions
        ))
        .routes(routes!(sessions::end_session))
        .merge(guessable)
}
