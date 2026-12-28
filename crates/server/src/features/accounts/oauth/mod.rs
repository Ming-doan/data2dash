//! Login with Google and GitHub, with the authorization code flow and PKCE. `docs/oauth.md`
//! says how the accounts and the logins at a provider belong together.

mod account;
pub mod callback;
mod config;
mod flow;
mod gateway;
pub mod identities;
pub mod login;
mod profile;
mod queries;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use config::OauthClients;
pub use gateway::Gateway;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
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
}
