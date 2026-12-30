//! OAuth token exchange and renewal for source connectors. Tokens live only in short-lived
//! memory during the call and are never written to logs or the database.

use std::time::Duration;

use axum::http::StatusCode;
use data2dash_protocol::oauth::RefreshOAuthTokenAnswer;
use oauth2::{
    AuthType, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet,
    EndpointSet, HttpRequest, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken,
    RequestTokenError, Scope, TokenResponse, TokenUrl, basic::BasicClient,
};
use serde_json::Value;

use super::SourceOAuthProvider;
use crate::{
    error::ApiError,
    features::accounts::{OauthClient, oauth_answer},
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Endpoints {
    authorize: String,
    token: String,
}

#[derive(Clone)]
pub struct SourceOAuthGateway {
    http: reqwest::Client,
    google: Endpoints,
}

pub struct Authorization {
    pub url: String,
    pub pkce_verifier: String,
}

pub struct ExchangedTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshFailure {
    Revoked,
    Failed,
}

type OauthClient2 =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

pub fn oauth_failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "oauth_failed")
}

impl SourceOAuthGateway {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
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
            },
        }
    }

    #[cfg(feature = "fake-providers")]
    pub fn use_base(&mut self, base: &str) {
        let api = format!("{base}/{}", SourceOAuthProvider::Google.name());
        self.google = Endpoints {
            authorize: format!("{api}/authorize"),
            token: format!("{api}/token"),
        };
    }

    fn endpoints(&self, provider: SourceOAuthProvider) -> &Endpoints {
        match provider {
            SourceOAuthProvider::Google => &self.google,
        }
    }

    fn client(
        &self,
        provider: SourceOAuthProvider,
        client: &OauthClient,
        origin: &str,
    ) -> Result<OauthClient2, ApiError> {
        let endpoints = self.endpoints(provider);
        let callback = format!("{origin}/api/sources/oauth/{}/callback", provider.name());
        let invalid = |_| oauth_failed();
        Ok(BasicClient::new(ClientId::new(client.id.clone()))
            .set_client_secret(ClientSecret::new(client.secret.clone()))
            .set_auth_type(AuthType::RequestBody)
            .set_auth_uri(AuthUrl::new(endpoints.authorize.clone()).map_err(invalid)?)
            .set_token_uri(TokenUrl::new(endpoints.token.clone()).map_err(invalid)?)
            .set_redirect_uri(RedirectUrl::new(callback).map_err(invalid)?))
    }

    pub fn authorization(
        &self,
        provider: SourceOAuthProvider,
        client: &OauthClient,
        origin: &str,
        state: String,
    ) -> Result<Authorization, ApiError> {
        let scopes: &[&str] = match provider {
            SourceOAuthProvider::Google => &["https://www.googleapis.com/auth/drive.file"],
        };
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let oauth_client = self.client(provider, client, origin)?;
        let mut req = oauth_client
            .authorize_url(|| CsrfToken::new(state))
            .add_scopes(scopes.iter().map(|scope| Scope::new((*scope).into())))
            .set_pkce_challenge(challenge);
        if provider == SourceOAuthProvider::Google {
            req = req
                .add_extra_param("access_type", "offline")
                .add_extra_param("prompt", "consent");
        }
        let (url, _) = req.url();
        Ok(Authorization {
            url: url.into(),
            pkce_verifier: verifier.into_secret(),
        })
    }

    pub async fn exchange_code(
        &self,
        provider: SourceOAuthProvider,
        client: &OauthClient,
        origin: &str,
        code: String,
        pkce_verifier: String,
    ) -> Result<ExchangedTokens, ApiError> {
        let send = |request: HttpRequest| {
            let http = self.http.clone();
            async move { oauth_answer::send(http, request.try_into()?).await }
        };
        let tokens = self
            .client(provider, client, origin)?
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
            .request_async(&send)
            .await
            .map_err(|error| {
                let cause = token_error_cause(&error);
                tracing::warn!(
                    provider = provider.name(),
                    cause,
                    "source OAuth code exchange refused"
                );
                oauth_failed()
            })?;

        Ok(ExchangedTokens {
            access_token: tokens.access_token().secret().to_owned(),
            refresh_token: tokens
                .refresh_token()
                .map(|token| token.secret().to_owned()),
            expires_in_secs: tokens.expires_in().map(|duration| duration.as_secs()),
        })
    }

    pub async fn refresh(
        &self,
        provider: SourceOAuthProvider,
        client: &OauthClient,
        refresh_token: &str,
    ) -> Result<RefreshOAuthTokenAnswer, RefreshFailure> {
        let send = |request: HttpRequest| {
            let http = self.http.clone();
            async move { oauth_answer::send(http, request.try_into()?).await }
        };
        let oauth_client = self
            .client(provider, client, "https://example.com")
            .map_err(|_| RefreshFailure::Failed)?;
        let token = RefreshToken::new(refresh_token.to_owned());
        let response = oauth_client
            .exchange_refresh_token(&token)
            .request_async(&send)
            .await
            .map_err(|error| {
                let cause = token_error_cause(&error);
                tracing::warn!(
                    provider = provider.name(),
                    cause,
                    "source OAuth refresh failed"
                );
                if matches!(cause.as_str(), "invalid_grant" | "unauthorized_client") {
                    RefreshFailure::Revoked
                } else {
                    RefreshFailure::Failed
                }
            })?;

        Ok(RefreshOAuthTokenAnswer {
            access_token: response.access_token().secret().to_owned(),
            refresh_token: response
                .refresh_token()
                .map(|token| token.secret().to_owned()),
            binding: None,
            expires_in: response.expires_in().map(|duration| duration.as_secs()),
        })
    }
}

impl Default for SourceOAuthGateway {
    fn default() -> Self {
        Self::new()
    }
}

fn token_error_cause(
    error: &RequestTokenError<
        crate::features::accounts::oauth_answer::AnswerError,
        oauth2::basic::BasicErrorResponse,
    >,
) -> String {
    match error {
        RequestTokenError::ServerResponse(refusal) => code_of(Some(refusal.error().as_ref())),
        RequestTokenError::Parse(_, body) => code_in(body),
        RequestTokenError::Request(err) => err.to_string(),
        RequestTokenError::Other(_) => "not usable".into(),
    }
}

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

fn code_in(body: &[u8]) -> String {
    let answer = serde_json::from_slice::<Value>(body).ok();
    code_of(answer.as_ref().and_then(|answer| answer["error"].as_str()))
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[tokio::test]
    async fn refresh_maps_invalid_grant_with_error_description_to_revoked() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let body = r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#;
            let reply = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        });

        let mut gateway = SourceOAuthGateway::new();
        gateway.use_base(&format!("http://{addr}"));
        let client = OauthClient {
            id: "client-id".into(),
            secret: "client-secret".into(),
        };
        let err = gateway
            .refresh(SourceOAuthProvider::Google, &client, "stale-refresh")
            .await
            .unwrap_err();
        assert_eq!(err, RefreshFailure::Revoked);
    }
}
