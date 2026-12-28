//! Personal profile, preferences, and account deletion.

use axum::{Extension, Json, extract::State, http::StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

use super::{
    CurrentUser, address,
    login::Account,
    password, queries,
    session::{self, SetCookie},
};
use crate::{
    error::{ApiError, ErrorBody},
    http::client_ip::ClientIp,
    state::AppState,
};

const MAX_DISPLAY_NAME_CHARACTERS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePreference {
    En,
    Vi,
}

impl LanguagePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Vi => "vi",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "vi" => Self::Vi,
            _ => Self::En,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateAccount {
    /// 1 to 80 characters after trimming. Send `null` or an empty string to clear.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<String>)]
    display_name: Option<Option<String>>,
    language: Option<LanguagePreference>,
    theme: Option<ThemePreference>,
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteAccount {
    /// Must match the account's email address.
    confirm_email: String,
    /// Required when the account has a password.
    password: Option<String>,
}

/// Updates the logged-in user's display name, language, or theme.
#[utoipa::path(
    patch,
    path = "/api/v1/auth/me",
    request_body = UpdateAccount,
    responses((status = OK, body = Account), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn update_me(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<UpdateAccount>,
) -> Result<Json<Account>, ApiError> {
    let display_name = match body.display_name {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                let length = trimmed.chars().count();
                if length > MAX_DISPLAY_NAME_CHARACTERS || trimmed.contains(char::is_control) {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "display_name_invalid",
                    ));
                }
                Some(Some(trimmed.to_owned()))
            }
        }
    };

    let language = body.language.map(LanguagePreference::as_str);
    let theme = body.theme.map(ThemePreference::as_str);

    let account = if display_name.is_none() && language.is_none() && theme.is_none() {
        Account::from(user)
    } else {
        let row = queries::update_account_settings(
            &state.db,
            user.id,
            display_name.as_ref().map(|value| value.as_deref()),
            language,
            theme,
        )
        .await?
        .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))?;
        Account::from(row)
    };
    Ok(Json(account))
}

/// Permanently deletes the logged-in account and all of its data.
#[utoipa::path(
    delete,
    path = "/api/v1/auth/account",
    request_body = DeleteAccount,
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn delete_account(
    State(state): State<AppState>,
    Extension(visitor): Extension<ClientIp>,
    user: CurrentUser,
    Json(body): Json<DeleteAccount>,
) -> Result<(SetCookie, StatusCode), ApiError> {
    if address::normalize(&body.confirm_email).as_deref() != Some(user.email.as_str()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "account_email_mismatch",
        ));
    }

    let stored_hash = queries::password_of(&state.db, user.id).await?;
    if let Some(hash) = stored_hash.as_deref() {
        let given = body
            .password
            .as_deref()
            .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "reauthentication_required"))?;
        let wrong = || ApiError::new(StatusCode::BAD_REQUEST, "wrong_password");
        let normalized = password::normalize(given);
        if normalized.chars().count() > password::MAX_CHARACTERS {
            return Err(wrong());
        }
        state.accounts.limits.login(&user.email, visitor)?;
        let matches = state
            .accounts
            .passwords
            .matches(normalized, Some(hash.to_owned()))
            .await?;
        if !matches {
            return Err(wrong());
        }
    }

    // Complete deletion, session termination, and runner disconnection even if the client drops.
    let connections = state.connections.clone();
    let task_state = state.clone();
    let user_id = user.id;
    let deleted = connections
        .spawn(async move {
            let mut tx = task_state.db.begin().await?;
            let ended = queries::delete_sessions(&mut *tx, user_id, None).await?;
            let removed = queries::delete_user(&mut *tx, user_id, stored_hash.as_deref()).await?;
            if !removed {
                return Ok::<_, sqlx::Error>(false);
            }
            tx.commit().await?;

            task_state.accounts.session_ends.announce(ended);
            task_state.runners.disconnect_account(user_id);
            Ok(true)
        })
        .await
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))??;

    if !deleted {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "reauthentication_required",
        ));
    }

    let cookie = session::with_cookie(session::clear_cookie(&state.config));
    Ok((cookie, StatusCode::NO_CONTENT))
}
