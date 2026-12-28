//! Who logged in at a provider: the stable ID and the verified address.

use axum::http::StatusCode;
use reqwest::header::ACCEPT;
use serde::{Deserialize, de::DeserializeOwned};

use super::{
    Provider,
    answer::{self, AnswerError},
};

pub struct Profile {
    /// The ID of the person at the provider. It never changes, unlike the address.
    pub subject: String,
    /// The address, only if the provider says that it is verified.
    pub verified_email: Option<String>,
}

/// The answer of the `userinfo` endpoint of OpenID Connect.
#[derive(Deserialize)]
struct GoogleUser {
    sub: String,
    email: Option<String>,
    #[serde(default)]
    email_verified: bool,
}

#[derive(Deserialize)]
struct GithubUser {
    id: u64,
}

#[derive(Deserialize)]
struct GithubEmail {
    email: String,
    primary: bool,
    verified: bool,
}

pub async fn read(
    http: &reqwest::Client,
    provider: Provider,
    api: &str,
    token: &str,
) -> Result<Profile, AnswerError> {
    match provider {
        Provider::Google => {
            let user: GoogleUser = get(http, &format!("{api}/userinfo"), token).await?;
            Ok(Profile {
                subject: user.sub,
                verified_email: user.email.filter(|_| user.email_verified),
            })
        }
        Provider::Github => {
            let user: GithubUser = get(http, &format!("{api}/user"), token).await?;
            // The address in the profile is the public one, which nobody has checked.
            let emails: Vec<GithubEmail> =
                get(http, &format!("{api}/user/emails?per_page=100"), token).await?;
            let primary = emails
                .into_iter()
                .find(|entry| entry.primary && entry.verified);
            Ok(Profile {
                subject: user.id.to_string(),
                verified_email: primary.map(|entry| entry.email),
            })
        }
    }
}

async fn get<T: DeserializeOwned>(
    http: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<T, AnswerError> {
    let request = http
        .get(url)
        .bearer_auth(token)
        .header(ACCEPT, "application/json")
        .build()?;
    let answer = answer::send(http.clone(), request).await?;
    // Also a redirect, which the client does not follow, is no profile.
    if answer.status() != StatusCode::OK {
        return Err(AnswerError::Status(answer.status()));
    }
    serde_json::from_slice(answer.body()).map_err(|_| AnswerError::Unreadable)
}
