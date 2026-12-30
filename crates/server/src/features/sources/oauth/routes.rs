use std::time::Duration;

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{CACHE_CONTROL, SET_COOKIE},
    },
    response::{AppendHeaders, IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use url::Url;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    SourceOAuthProvider,
    gateway::oauth_failed,
    queries::{self, SourceFlow},
    seal::{compute_refresh_binding, seal_oauth_token},
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        accounts::{
            CurrentUser, OauthClient, SetCookie, build_cookie, generate_token, hash_token,
            hex_token, read_cookie, with_cookie,
        },
        projects::{ProjectPermission, require_project_access},
        sources::{queries as source_queries, require_project_runner},
    },
    state::AppState,
};

const LIFETIME: Duration = Duration::from_secs(10 * 60);
const COOKIE: &str = "d2d_source_oauth";
const SESSION_COOKIE: &str = "d2d_session";
const MAX_PATH_BYTES: usize = 200;
const LOGIN_PAGE: &str = "/login";

#[derive(Serialize, ToSchema)]
pub struct SourceOAuthConfig {
    pub configured: bool,
    #[schema(required)]
    pub picker_key: Option<String>,
    #[schema(required)]
    pub app_id: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct StartSourceOAuth {
    pub kind: String,
    pub source_id: Option<Uuid>,
    pub next: Option<String>,
    #[serde(default)]
    pub picker: bool,
}

#[derive(Serialize, ToSchema)]
pub struct SourceOAuthAuthorize {
    pub url: String,
}

#[derive(Default, Deserialize)]
pub struct Returned {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

fn provider_client(state: &AppState, provider: SourceOAuthProvider) -> Option<&OauthClient> {
    match provider {
        SourceOAuthProvider::Google => {
            if state.config.google_sheets_ready() {
                state.config.oauth.google()
            } else {
                None
            }
        }
    }
}

fn next_path(next: Option<String>, fallback: String) -> Result<String, ApiError> {
    let next = next.unwrap_or(fallback);
    let is_path = next.starts_with('/')
        && !next.starts_with("//")
        && !next.contains('\\')
        && next.len() <= MAX_PATH_BYTES
        && next.bytes().all(|byte| byte.is_ascii_graphic());
    is_path
        .then_some(next)
        .ok_or_else(|| ApiError::from_status(StatusCode::BAD_REQUEST))
}

/// Returns whether a source OAuth provider is configured and any public Picker client parameters.
#[utoipa::path(
    get,
    path = "/api/v1/projects/{project_id}/sources/oauth/{provider}",
    params(("project_id" = Uuid, Path), ("provider" = SourceOAuthProvider, Path)),
    responses((status = OK, body = SourceOAuthConfig), (status = "4XX", body = ErrorBody)),
)]
pub async fn get_oauth_config(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, provider)): Path<(Uuid, String)>,
) -> Result<Json<SourceOAuthConfig>, ApiError> {
    require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let provider = SourceOAuthProvider::named(&provider)
        .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))?;
    let configured = provider_client(&state, provider).is_some();
    let (picker_key, app_id) = match provider {
        SourceOAuthProvider::Google if configured => (
            state.config.google_picker_key.clone(),
            state.config.google_picker_app_id().map(str::to_owned),
        ),
        _ => (None, None),
    };
    Ok(Json(SourceOAuthConfig {
        configured,
        picker_key,
        app_id,
    }))
}

/// Starts an OAuth authorization flow for adding or reconnecting a cloud source.
#[utoipa::path(
    post,
    path = "/api/v1/projects/{project_id}/sources/oauth/{provider}/start",
    params(("project_id" = Uuid, Path), ("provider" = SourceOAuthProvider, Path)),
    request_body = StartSourceOAuth,
    responses((status = OK, body = SourceOAuthAuthorize), (status = "4XX", body = ErrorBody)),
)]
pub async fn start_source_oauth(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((project_id, provider)): Path<(Uuid, String)>,
    Json(body): Json<StartSourceOAuth>,
) -> Result<(SetCookie, Json<SourceOAuthAuthorize>), ApiError> {
    let access = require_project_access(
        &state.db,
        user.id,
        project_id,
        ProjectPermission::ManageSources,
    )
    .await?;
    let provider = SourceOAuthProvider::named(&provider)
        .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))?;
    if !provider.supports_kind(&body.kind) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "connector_not_found",
        ));
    }
    let client = provider_client(&state, provider)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "oauth_not_configured"))?;
    let runner_id = require_project_runner(&state, access.project_id, access.owner_id).await?;
    if queries::runner_keys(&state.db, runner_id).await?.is_none() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"));
    }

    if let Some(source_id) = body.source_id {
        let existing = source_queries::find_source(&state.db, access.project_id, source_id)
            .await?
            .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))?;
        if existing.kind != body.kind {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "source_config_invalid",
            ));
        }
    }

    let fallback = match body.source_id {
        Some(_) => format!("/projects/{}/sources", access.project_id),
        None => format!(
            "/projects/{}/sources/new?kind={}",
            access.project_id, body.kind
        ),
    };
    let next = next_path(body.next, fallback)?;
    let secret = generate_token();
    let state_hash = hash_token(&secret);
    let authorization = state.source_oauth.authorization(
        provider,
        client,
        &state.config.public_origin,
        hex_token(&state_hash),
    )?;
    let flow = SourceFlow {
        pkce_verifier: authorization.pkce_verifier,
        session_id: user.session_id,
        project_id: access.project_id,
        source_id: body.source_id,
        kind: body.kind,
        next_path: next,
        picker: body.picker,
    };
    queries::add_flow(
        &state.db,
        &state_hash,
        provider.name(),
        &flow,
        LIFETIME.as_secs_f64(),
    )
    .await?;

    let cookie = build_cookie(&state.config, COOKIE, &secret, LIFETIME.as_secs());
    Ok((
        with_cookie(cookie),
        Json(SourceOAuthAuthorize {
            url: authorization.url,
        }),
    ))
}

/// Receives the OAuth callback for a data source, seals the token for the project's runner,
/// drops the plaintext token from the server, and redirects back to the web app via URL fragment.
#[utoipa::path(
    get,
    path = "/api/sources/oauth/{provider}/callback",
    params(
        ("provider" = SourceOAuthProvider, Path),
        ("state" = Option<String>, Query),
        ("code" = Option<String>, Query),
        ("error" = Option<String>, Query),
    ),
    responses((status = SEE_OTHER, description = "A page of the web app")),
)]
pub async fn source_oauth_callback(
    State(state): State<AppState>,
    provider: SourceOAuthProvider,
    headers: HeaderMap,
    returned: Result<Query<Returned>, QueryRejection>,
) -> Response {
    let Query(returned) = returned.unwrap_or_default();
    let invalid = || ApiError::new(StatusCode::BAD_REQUEST, "oauth_state_invalid");

    let Some(secret) = read_cookie(&headers, &state.config, COOKIE) else {
        return no_store(error_redirect(&state, LOGIN_PAGE, &invalid()));
    };
    let state_hash = hash_token(secret);
    if returned.state.as_deref() != Some(hex_token(&state_hash).as_str()) {
        return no_store(error_redirect(&state, LOGIN_PAGE, &invalid()));
    }
    let flow = match queries::take_flow(&state.db, &state_hash, provider.name()).await {
        Ok(Some(flow)) => flow,
        Ok(None) => return no_store(error_redirect(&state, LOGIN_PAGE, &invalid())),
        Err(_) => {
            return no_store(error_redirect(
                &state,
                LOGIN_PAGE,
                &ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR),
            ));
        }
    };

    let next = flow.next_path.clone();
    let clear = AppendHeaders([(SET_COOKIE, build_cookie(&state.config, COOKIE, "", 0))]);

    match finish(&state, provider, &headers, returned, flow).await {
        Ok(redirect) => no_store((clear, redirect)),
        Err(error) => no_store((clear, error_redirect(&state, &next, &error))),
    }
}

fn no_store(response: impl IntoResponse) -> Response {
    let mut res = response.into_response();
    res.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn finish(
    state: &AppState,
    provider: SourceOAuthProvider,
    headers: &HeaderMap,
    returned: Returned,
    flow: SourceFlow,
) -> Result<Redirect, ApiError> {
    let session_token = read_cookie(headers, &state.config, SESSION_COOKIE)
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "not_logged_in"))?;
    let user_id = queries::session_user(&state.db, flow.session_id, &hash_token(session_token))
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "not_logged_in"))?;
    let access = require_project_access(
        &state.db,
        user_id,
        flow.project_id,
        ProjectPermission::ManageSources,
    )
    .await?;

    if let Some(error) = returned.error {
        return Err(match error.as_str() {
            "access_denied" => ApiError::new(StatusCode::FORBIDDEN, "oauth_cancelled"),
            _ => oauth_failed(),
        });
    }
    let code = returned.code.ok_or_else(oauth_failed)?;
    let runner_id = require_project_runner(state, access.project_id, access.owner_id).await?;
    let keys = queries::runner_keys(&state.db, runner_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "runner_not_found"))?;
    let client = provider_client(state, provider).ok_or_else(oauth_failed)?;

    let tokens = state
        .source_oauth
        .exchange_code(
            provider,
            client,
            &state.config.public_origin,
            code,
            flow.pkce_verifier,
        )
        .await?;

    let expires_at = tokens.expires_in_secs.map(|secs| {
        OffsetDateTime::now_utc()
            .unix_timestamp()
            .saturating_add(i64::try_from(secs).unwrap_or(i64::MAX))
    });
    let refresh_binding = tokens.refresh_token.as_deref().map(|refresh_token| {
        compute_refresh_binding(
            &client.secret,
            runner_id,
            flow.project_id,
            &flow.kind,
            refresh_token,
        )
    });
    let payload = serde_json::json!({
        "access_token": tokens.access_token,
        "refresh_token": tokens.refresh_token,
        "refresh_binding": refresh_binding,
        "expires_at": expires_at,
    })
    .to_string();
    let sealed = seal_oauth_token(
        &keys.sealing_key,
        &keys.signing_key,
        flow.project_id,
        &flow.kind,
        &payload,
    )?;
    let sealed_json = serde_json::to_string(&sealed)
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))?;

    let mut fragment = url::form_urlencoded::Serializer::new(String::new());
    fragment.append_pair("provider", provider.name());
    fragment.append_pair("project_id", &flow.project_id.to_string());
    fragment.append_pair("kind", &flow.kind);
    fragment.append_pair("next", &flow.next_path);
    if let Some(source_id) = flow.source_id {
        fragment.append_pair("source_id", &source_id.to_string());
    }
    fragment.append_pair("sealed_secret", &sealed_json);
    if flow.picker {
        fragment.append_pair("picker_token", &tokens.access_token);
    }

    let mut url = Url::parse(&format!(
        "{}/sources/oauth/callback",
        state.config.public_origin
    ))
    .expect("our origin and a path");
    url.set_fragment(Some(&fragment.finish()));
    Ok(Redirect::to(url.as_str()))
}

fn error_redirect(state: &AppState, path: &str, error: &ApiError) -> Redirect {
    let origin = &state.config.public_origin;
    let mut url = Url::parse(&format!("{origin}{path}")).expect("our origin and a path");
    url.query_pairs_mut().append_pair("error", error.code());
    Redirect::to(url.as_str())
}
