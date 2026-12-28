//! Where a provider sends the browser back. Every answer is a redirect into the web app, and a
//! failure is a code of ours in `?error=`, never a text of the provider.

use axum::{
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, header::SET_COOKIE},
    response::{AppendHeaders, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use url::Url;

use super::{Provider, account, flow, gateway, queries::Flow};
use crate::{error::ApiError, features::accounts::session::SetCookie, state::AppState};

const LOGIN_PAGE: &str = "/login";

#[derive(Default, Deserialize)]
pub struct Returned {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

/// Finishes a login, a registration or the linking of a provider.
#[utoipa::path(
    get,
    path = "/api/auth/{provider}/callback",
    params(
        ("provider" = Provider, Path),
        ("state" = Option<String>, Query),
        ("code" = Option<String>, Query),
        ("error" = Option<String>, Query),
    ),
    responses((status = SEE_OTHER, description = "A page of the web app")),
)]
pub(in crate::features::accounts) async fn callback(
    State(state): State<AppState>,
    Path(provider): Path<Provider>,
    headers: HeaderMap,
    returned: Result<Query<Returned>, QueryRejection>,
) -> Response {
    // A query that cannot be read, such as one with two `state`, has no state.
    let Query(returned) = returned.unwrap_or_default();

    // Before anything else. A stranger's link changes nothing, not even the cookie of a login
    // that is on its way.
    let flow = match flow::take(&state, provider, &headers, returned.state.as_deref()).await {
        Ok(flow) => flow,
        Err(error) => return page(&state, LOGIN_PAGE, Some(&error)).into_response(),
    };

    let linking = flow.link_session_id.is_some();
    let next = flow.next_path.clone();
    let clear = AppendHeaders([(SET_COOKIE, flow::clear_cookie(&state))]);
    match finish(&state, provider, &headers, returned, flow).await {
        Ok(session) => (clear, session, page(&state, &next, None)).into_response(),
        Err(error) => {
            let failed_on = if linking { &next } else { LOGIN_PAGE };
            (clear, page(&state, failed_on, Some(&error))).into_response()
        }
    }
}

/// Returns the cookie of the new session, if this was a login.
async fn finish(
    state: &AppState,
    provider: Provider,
    headers: &HeaderMap,
    returned: Returned,
    flow: Flow,
) -> Result<Option<SetCookie>, ApiError> {
    if let Some(error) = returned.error {
        return Err(match error.as_str() {
            "access_denied" => ApiError::new(axum::http::StatusCode::FORBIDDEN, "oauth_cancelled"),
            _ => gateway::failed(),
        });
    }
    let code = returned.code.ok_or_else(gateway::failed)?;
    let client = state.config.oauth.get(provider);
    let profile = state
        .accounts
        .providers
        .profile(
            provider,
            client.ok_or_else(gateway::failed)?,
            &state.config.public_origin,
            code,
            flow.pkce_verifier,
        )
        .await?;
    match flow.link_session_id {
        Some(session_id) => {
            account::link(state, provider, headers, session_id, profile).await?;
            Ok(None)
        }
        None => account::sign_in(state, provider, headers, profile)
            .await
            .map(Some),
    }
}

/// A redirect to a path of the web app.
fn page(state: &AppState, path: &str, error: Option<&ApiError>) -> Redirect {
    let origin = &state.config.public_origin;
    // The path starts with `/`, so nothing in it can change the host.
    let mut url = Url::parse(&format!("{origin}{path}")).expect("our origin and a path");
    if let Some(error) = error {
        url.query_pairs_mut().append_pair("error", error.code());
    }
    Redirect::to(url.as_str())
}
