//! The runners of an account: create, list, rename, revoke, and new pairing codes.

use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use data2dash_protocol::identity::{PairingCode, PublicKeys};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    auth::RunnerIdentity,
    queries::{self, RunnerRow, UsingProject},
    registry::Runners,
};
use crate::{
    error::{ApiError, ErrorBody},
    features::accounts::CurrentUser,
    state::AppState,
};

const CODE_LIFETIME: Duration = Duration::from_secs(10 * 60);
const MAX_NAME_CHARACTERS: usize = 60;
/// Far more than a person needs. It keeps lists short and one account from filling the server.
const MAX_RUNNERS: i64 = 50;

#[derive(Deserialize, ToSchema)]
pub struct RunnerName {
    /// 1 to 60 characters. Spaces around it are removed.
    name: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunnerStatus {
    /// It waits for a runner that uses its pairing code.
    NotPaired,
    Online,
    Offline,
    /// Its version was too old at the last try to connect.
    UpdateNeeded,
}

#[derive(Serialize, ToSchema)]
pub struct Runner {
    id: Uuid,
    name: String,
    status: RunnerStatus,
    /// Two programs with the same keys took the connection from each other in the last minutes.
    /// Somebody copied the data folder of the runner.
    connected_twice: bool,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    /// The end of the newest pairing code. Empty after the pairing.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    pairing_expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    paired_at: Option<OffsetDateTime>,
    /// The start or the end of the last connection.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required)]
    last_seen_at: Option<OffsetDateTime>,
    /// The version of the runner program.
    #[schema(required)]
    software: Option<String>,
    /// Empty before the pairing.
    #[schema(required)]
    keys: Option<RunnerKeys>,
    /// The projects of the account that use this runner, by name.
    projects: Vec<RunnerProject>,
}

#[derive(Serialize, ToSchema)]
pub struct RunnerProject {
    id: Uuid,
    name: String,
}

/// The public keys as the runner sent them, in base64. `docs/pairing.md` says how to check them.
#[derive(Serialize, ToSchema)]
pub struct RunnerKeys {
    /// Ed25519.
    signing_key: String,
    /// X25519, for secrets that only the runner may read.
    sealing_key: String,
    /// The signature of the sealing key by the signing key.
    sealing_key_signature: String,
    /// Of both keys. The log of the runner shows the same text.
    fingerprint: String,
}

/// Shown once. The server keeps only a hash.
#[derive(Serialize, ToSchema)]
pub struct NewPairingCode {
    #[schema(example = "7Q2M-0XKD-93TB")]
    code: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    /// The time that is left. It does not depend on the clock of the browser.
    expires_in_seconds: u64,
}

impl NewPairingCode {
    fn new(code: &PairingCode, expires_at: OffsetDateTime) -> Self {
        Self {
            code: code.to_string(),
            expires_at,
            expires_in_seconds: CODE_LIFETIME.as_secs(),
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct NewRunner {
    runner: Runner,
    pairing: NewPairingCode,
}

impl From<PublicKeys> for RunnerKeys {
    fn from(keys: PublicKeys) -> Self {
        Self {
            signing_key: keys.signing_key.encode(),
            sealing_key: keys.sealing_key.encode(),
            sealing_key_signature: keys.sealing_key_signature.encode(),
            fingerprint: keys.fingerprint(),
        }
    }
}

impl Runner {
    fn new(row: RunnerRow, runners: &Runners, used: &[UsingProject]) -> Result<Self, ApiError> {
        let connection = runners.connection(row.id);
        let keys = match (
            &row.signing_key,
            &row.sealing_key,
            &row.sealing_key_signature,
        ) {
            (Some(signing_key), Some(sealing_key), Some(signature)) => Some(PublicKeys {
                signing_key: queries::key(signing_key)?,
                sealing_key: queries::key(sealing_key)?,
                sealing_key_signature: queries::key(signature)?,
            }),
            _ => None,
        };
        Ok(Self {
            status: match (&connection, row.paired_at) {
                (_, None) => RunnerStatus::NotPaired,
                (Some(_), _) => RunnerStatus::Online,
                (None, _) if row.update_needed => RunnerStatus::UpdateNeeded,
                (None, _) => RunnerStatus::Offline,
            },
            connected_twice: connection.as_ref().is_some_and(|it| it.connected_twice),
            pairing_expires_at: row.paired_at.is_none().then_some(row.pairing_expires_at),
            // The database hears of a new connection a moment later.
            software: connection.map(|it| it.software).or(row.software),
            id: row.id,
            name: row.name,
            created_at: row.created_at,
            paired_at: row.paired_at,
            last_seen_at: row.last_seen_at,
            keys: keys.map(RunnerKeys::from),
            projects: used
                .iter()
                .filter(|project| project.runner_id == row.id)
                .map(|project| RunnerProject {
                    id: project.id,
                    name: project.name.clone(),
                })
                .collect(),
        })
    }
}

impl RunnerName {
    fn checked(&self) -> Result<&str, ApiError> {
        let name = self.name.trim();
        let length = name.chars().count();
        if !(1..=MAX_NAME_CHARACTERS).contains(&length) || name.contains(char::is_control) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "runner_name_invalid",
            ));
        }
        Ok(name)
    }
}

fn new_code() -> PairingCode {
    let mut random = [0; 12];
    getrandom::fill(&mut random).expect("the operating system gives random bytes");
    PairingCode::from_random(random)
}

fn not_found() -> ApiError {
    ApiError::from_status(StatusCode::NOT_FOUND)
}

/// Creates a runner and the code that pairs it.
#[utoipa::path(
    post,
    path = "/api/v1/runners",
    request_body = RunnerName,
    responses((status = CREATED, body = NewRunner), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn create_runner(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<RunnerName>,
) -> Result<(StatusCode, Json<NewRunner>), ApiError> {
    let name = body.checked()?;
    let code = new_code();
    let seconds = CODE_LIFETIME.as_secs_f64();
    let row = queries::create(&state.db, user.id, name, &code.hash(), seconds, MAX_RUNNERS)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "too_many_runners"))?;
    let pairing = NewPairingCode::new(&code, row.pairing_expires_at);
    let runner = Runner::new(row, &state.runners, &[])?;
    Ok((StatusCode::CREATED, Json(NewRunner { runner, pairing })))
}

/// The runners of the account, the oldest first. Revoked ones are left out.
#[utoipa::path(
    get,
    path = "/api/v1/runners",
    responses((status = OK, body = [Runner]), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn list_runners(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Vec<Runner>>, ApiError> {
    let rows = queries::list(&state.db, user.id).await?;
    let used = queries::projects_using(&state.db, user.id).await?;
    let runners = rows
        .into_iter()
        .map(|row| Runner::new(row, &state.runners, &used));
    Ok(Json(runners.collect::<Result<_, _>>()?))
}

/// Gives a runner another name.
#[utoipa::path(
    patch,
    path = "/api/v1/runners/{id}",
    params(("id" = Uuid, Path)),
    request_body = RunnerName,
    responses((status = OK, body = Runner), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn rename_runner(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
    Json(body): Json<RunnerName>,
) -> Result<Json<Runner>, ApiError> {
    let row = queries::rename(&state.db, user.id, id, body.checked()?)
        .await?
        .ok_or_else(not_found)?;
    let used = queries::projects_using(&state.db, user.id).await?;
    Ok(Json(Runner::new(row, &state.runners, &used)?))
}

/// Disconnects a runner and never lets it back in. Its open code stops working too.
#[utoipa::path(
    delete,
    path = "/api/v1/runners/{id}",
    params(("id" = Uuid, Path)),
    responses((status = NO_CONTENT), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn revoke_runner(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    // A task of its own: when the browser leaves in the middle, the runner must still go.
    let connections = state.connections.clone();
    let revoking = connections.spawn(async move {
        let found = queries::revoke(&state.db, user.id, id).await?;
        if found {
            state.query_runs.cancel_runner(id);
            state.chat_turns.cancel_runner(id);
            let identity = RunnerIdentity {
                runner_id: id,
                account_id: user.id,
            };
            state.runners.revoked(identity, &state.live);
            tracing::info!(runner_id = %id, "a runner was revoked");
        }
        Ok::<_, sqlx::Error>(found)
    });
    let found = revoking
        .await
        .map_err(|_| ApiError::from_status(StatusCode::INTERNAL_SERVER_ERROR))??;
    if found {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_found())
    }
}

/// Makes a new code for a runner that is not paired yet. The old code stops working.
#[utoipa::path(
    post,
    path = "/api/v1/runners/{id}/pairing-code",
    params(("id" = Uuid, Path)),
    responses((status = OK, body = NewPairingCode), (status = "4XX", body = ErrorBody)),
)]
pub(super) async fn renew_pairing_code(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<NewPairingCode>, ApiError> {
    let code = new_code();
    let seconds = CODE_LIFETIME.as_secs_f64();
    let renewed = queries::renew_code(&state.db, user.id, id, &code.hash(), seconds).await?;
    let Some(expires_at) = renewed else {
        return Err(if queries::exists(&state.db, user.id, id).await? {
            ApiError::new(StatusCode::CONFLICT, "runner_already_paired")
        } else {
            not_found()
        });
    };
    Ok(Json(NewPairingCode::new(&code, expires_at)))
}
