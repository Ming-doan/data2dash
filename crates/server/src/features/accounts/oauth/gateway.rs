//! The requests to the providers. Their tokens live only as long as one of these calls.

use std::time::Duration;

use axum::http::StatusCode;
use oauth2::{
    AuthType, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet,
    EndpointSet, HttpRequest, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError,
    Scope, TokenResponse, TokenUrl, basic::BasicClient,
};
use serde_json::Value;

use super::{Provider, answer, config::Client, profile, profile::Profile};
use crate::error::ApiError;

const TIMEOUT: Duration = Duration::from_secs(10);

/// Where one provider listens.
#[derive(Clone)]
struct Endpoints {
    authorize: String,
    token: String,
    /// Where the profile of the person is read.
    api: String,
}

#[derive(Clone)]
pub struct Gateway {
    http: reqwest::Client,
    google: Endpoints,
    github: Endpoints,
}

/// The address of the authorization page, and the secret that redeems its code.
pub struct Authorization {
    pub url: String,
    pub pkce_verifier: String,
}

type OauthClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

/// What the callback reports for every failure at a provider. The cause goes to the log.
pub fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "oauth_failed")
}

impl Gateway {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            // A redirect could carry the code or a token to another address.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .user_agent("data2dash")
            .build()
            .expect("the system has root certificates");
        Self {
            http,
            google: Endpoints {
                authorize: "https://accounts.google.com/o/oauth2/v2/auth".into(),
                token: "https://oauth2.googleapis.com/token".into(),
                api: "https://openidconnect.googleapis.com/v1".into(),
            },
            github: Endpoints {
                authorize: "https://github.com/login/oauth/authorize".into(),
                token: "https://github.com/login/oauth/access_token".into(),
                api: "https://api.github.com".into(),
            },
        }
    }

    #[cfg(feature = "fake-providers")]
    pub fn use_base(&mut self, base: &str) {
        let at = |provider: Provider| {
            let api = format!("{base}/{}", provider.name());
            Endpoints {
                authorize: format!("{api}/authorize"),
                token: format!("{api}/token"),
                api,
            }
        };
        self.google = at(Provider::Google);
        self.github = at(Provider::Github);
    }

    fn endpoints(&self, provider: Provider) -> &Endpoints {
        match provider {
            Provider::Google => &self.google,
            Provider::Github => &self.github,
        }
    }

    fn client(
        &self,
        provider: Provider,
        client: &Client,
        origin: &str,
    ) -> Result<OauthClient, ApiError> {
        let endpoints = self.endpoints(provider);
        let callback = format!("{origin}/api/auth/{}/callback", provider.name());
        let invalid = |_| failed();
        Ok(BasicClient::new(ClientId::new(client.id.clone()))
            .set_client_secret(ClientSecret::new(client.secret.clone()))
            .set_auth_type(AuthType::RequestBody)
            .set_auth_uri(AuthUrl::new(endpoints.authorize.clone()).map_err(invalid)?)
            .set_token_uri(TokenUrl::new(endpoints.token.clone()).map_err(invalid)?)
            .set_redirect_uri(RedirectUrl::new(callback).map_err(invalid)?))
    }

    pub fn authorization(
        &self,
        provider: Provider,
        client: &Client,
        origin: &str,
        state: String,
    ) -> Result<Authorization, ApiError> {
        let scopes: &[&str] = match provider {
            Provider::Google => &["openid", "email", "profile"],
            Provider::Github => &["read:user", "user:email"],
        };
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, _) = self
            .client(provider, client, origin)?
            .authorize_url(|| CsrfToken::new(state))
            .add_scopes(scopes.iter().map(|scope| Scope::new((*scope).into())))
            .set_pkce_challenge(challenge)
            .url();
        Ok(Authorization {
            url: url.into(),
            pkce_verifier: verifier.into_secret(),
        })
    }

    /// Redeems the code and reads who logged in.
    pub async fn profile(
        &self,
        provider: Provider,
        client: &Client,
        origin: &str,
        code: String,
        pkce_verifier: String,
    ) -> Result<Profile, ApiError> {
        let send = |request: HttpRequest| {
            let http = self.http.clone();
            async move { answer::send(http, request.try_into()?).await }
        };
        let tokens = self
            .client(provider, client, origin)?
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
            .request_async(&send)
            .await
            .map_err(|error| {
                // Never the whole error: an answer that cannot be read may hold a token.
                let cause = match &error {
                    RequestTokenError::ServerResponse(refusal) => {
                        code_of(Some(refusal.error().as_ref()))
                    }
                    RequestTokenError::Parse(_, body) => code_in(body),
                    RequestTokenError::Request(error) => error.to_string(),
                    RequestTokenError::Other(_) => "not usable".into(),
                };
                let provider = provider.name();
                tracing::warn!(provider, cause, "the provider refused a code");
                failed()
            })?;
        let token = tokens.access_token().secret();
        let api = &self.endpoints(provider).api;
        profile::read(&self.http, provider, api, token)
            .await
            .map_err(|error| {
                let provider = provider.name();
                tracing::warn!(provider, %error, "the provider gave no profile");
                failed()
            })
    }
}

/// A reason of the provider, only if it looks like a code and nothing else, because it goes to
/// the log.
fn code_of(reason: Option<&str>) -> String {
    let is_code = |code: &&str| {
        code.len() <= 40
            && code
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
    };
    reason
        .filter(is_code)
        .map_or_else(|| "not readable".into(), str::to_owned)
}

/// The reason in an answer that is not the expected one. GitHub refuses a code with status 200,
/// so its reason is only found here.
fn code_in(body: &[u8]) -> String {
    let answer = serde_json::from_slice::<Value>(body).ok();
    code_of(answer.as_ref().and_then(|answer| answer["error"].as_str()))
}
