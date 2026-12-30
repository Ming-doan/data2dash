//! Shared OAuth helper for data sources (Google Sheets, and future Excel Online / CRM sources).
//! The server exchanges codes and refreshes tokens with its client secret, seals the tokens for
//! the project's runner, and never stores or logs any provider token.

mod gateway;
mod queries;
pub mod routes;
mod seal;

use axum::{
    extract::{FromRequestParts, Path},
    http::{StatusCode, request::Parts},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::ApiError;

pub use gateway::{RefreshFailure, SourceOAuthGateway};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SourceOAuthProvider {
    Google,
}

impl SourceOAuthProvider {
    const ALL: [Self; 1] = [Self::Google];

    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.name() == name)
    }

    pub fn supports_kind(self, kind: &str) -> bool {
        match self {
            Self::Google => kind == "google_sheets",
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for SourceOAuthProvider {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let name = Path::<String>::from_request_parts(parts, state).await;
        name.ok()
            .and_then(|Path(name)| Self::named(&name))
            .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))
    }
}
