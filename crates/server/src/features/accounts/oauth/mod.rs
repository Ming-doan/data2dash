//! Login with Google and GitHub, with the authorization code flow and PKCE. `docs/oauth.md`
//! says how the accounts and the logins at a provider belong together.

mod account;
pub(crate) mod answer;
pub mod callback;
mod config;
mod flow;
mod gateway;
pub mod identities;
pub mod login;
mod profile;
mod queries;

use axum::{
    extract::{FromRequestParts, Path},
    http::{StatusCode, request::Parts},
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::error::ApiError;

pub use config::{Client, OauthClients};
pub use gateway::Gateway;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Google,
    Github,
}

impl Provider {
    const ALL: [Self; 2] = [Self::Google, Self::Github];

    /// As in addresses and in the database.
    fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Github => "github",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.name() == name)
    }
}

/// The `{provider}` of a path. Another name is an address that does not exist.
impl<S: Send + Sync> FromRequestParts<S> for Provider {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let name = Path::<String>::from_request_parts(parts, state).await;
        name.ok()
            .and_then(|Path(name)| Self::named(&name))
            .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))
    }
}
