//! Personal profile, preferences, and account deletion.

use axum::{Extension, Json, extract::State, http::StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    CurrentUser, address,
    confirm::confirm_person,
    login::Account,
    queries,
    session::{self, SetCookie},
};
use crate::{
    error::{ApiError, ErrorBody},
    features::{
        members,
        projects::{
            self, ProjectAccessChangedEvent, ProjectMembersChangedEvent, ProjectPermission,
        },
        sources,
    },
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

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "en" => Some(Self::En),
            "vi" => Some(Self::Vi),
            _ => None,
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

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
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
    /// Save `language` and `theme` only where the account has no choice yet.
    #[serde(default)]
    only_if_unset: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct DeleteAccount {
    /// Must match the account's email address.
    confirm_email: String,
    /// Required when the account has a password. One without has to have logged in within the
    /// last 10 minutes.
    password: Option<String>,
}

/// A shared project owned by the account that will be deleted with it.
#[derive(Serialize, ToSchema)]
pub struct SharedProjectSummary {
    pub id: Uuid,
    pub name: String,
    pub member_count: i64,
}

/// What deleting the account cannot remove.
#[derive(Serialize, ToSchema)]
pub struct DeletionPreview {
    /// A runner that is not connected holds passwords of sources.
    offline_secrets: bool,
    /// Shared projects owned by this account that will be deleted with it.
    shared_projects: Vec<SharedProjectSummary>,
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
            body.only_if_unset,
        )
        .await?
        .ok_or_else(|| ApiError::from_status(StatusCode::NOT_FOUND))?;
        Account::from(row)
    };
    Ok(Json(account))
}

/// What to tell the user before the account is deleted.
#[utoipa::path(
    get,
    path = "/api/v1/auth/account",
    responses((status = OK, body = DeletionPreview), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn deletion_preview(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<DeletionPreview>, ApiError> {
    let secrets = sources::held_secrets(&state.db, user.id).await?;
    let offline_secrets = secrets
        .iter()
        .any(|secret| state.runners.get(secret.runner_id).is_none());
    let shared_projects = projects::list_shared_owned_projects(&state.db, user.id)
        .await?
        .into_iter()
        .map(|row| SharedProjectSummary {
            id: row.id,
            name: row.name,
            member_count: row.member_count,
        })
        .collect();
    Ok(Json(DeletionPreview {
        offline_secrets,
        shared_projects,
    }))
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

    let stored_hash = confirm_person(&state, &user, visitor, body.password).await?;

    // Complete deletion, session termination, and runner disconnection even if the client drops.
    let connections = state.connections.clone();
    let task_state = state.clone();
    let user_id = user.id;
    let user_email = user.email;
    let deleted = connections
        .spawn(async move {
            let mut tx = task_state.db.begin().await?;
            let ended = queries::delete_sessions(&mut *tx, user_id, None).await?;
            let member_projects = members::member_project_ids(&mut *tx, user_id).await?;
            let owned_projects =
                sqlx::query_scalar!("SELECT id FROM projects WHERE owner_id = $1", user_id)
                    .fetch_all(&mut *tx)
                    .await?;
            let cascade_targets = members::owned_project_members(&mut *tx, user_id).await?;
            // Read before the rows go by cascade.
            sources::lock_runners(&mut tx, user_id).await?;
            let secrets = sources::held_secrets(&mut *tx, user_id).await?;
            members::scrub_deleted_user_events(&mut tx, user_id, &user_email).await?;
            let removed = queries::delete_user(&mut *tx, user_id, stored_hash.as_deref()).await?;
            if !removed {
                return Ok::<_, sqlx::Error>(false);
            }
            tx.commit().await?;

            task_state.query_runs.cancel_user(user_id);
            task_state.chat_turns.cancel_user(user_id);
            for project_id in owned_projects {
                task_state.query_runs.cancel_project(project_id);
                task_state.chat_turns.cancel_project(project_id);
            }

            for target in cascade_targets {
                task_state.live.publish(
                    target.user_id,
                    &ProjectAccessChangedEvent {
                        project_id: target.project_id,
                        role: None,
                    },
                );
            }
            for project_id in member_projects {
                task_state
                    .live
                    .publish_project(
                        &task_state.db,
                        project_id,
                        ProjectPermission::ViewProject,
                        &ProjectMembersChangedEvent { project_id },
                    )
                    .await;
            }
            sources::delete_secrets_of_account(&task_state, secrets).await;
            task_state.runners.disconnect_account(user_id);
            // Last, so that the browser which asked keeps its socket until it has the answer.
            task_state.accounts.session_ends.announce(ended);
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
