use sqlx::PgPool;
use uuid::Uuid;

pub struct SourceFlow {
    pub pkce_verifier: String,
    pub session_id: Uuid,
    pub project_id: Uuid,
    pub source_id: Option<Uuid>,
    pub kind: String,
    pub next_path: String,
    pub picker: bool,
}

pub async fn add_flow(
    db: &PgPool,
    state_hash: &[u8],
    provider: &str,
    flow: &SourceFlow,
    lifetime_seconds: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH expired AS (DELETE FROM source_oauth_flows WHERE expires_at <= now())
         INSERT INTO source_oauth_flows (
             state_hash, provider, pkce_verifier, session_id,
             project_id, source_id, kind, next_path, picker, expires_at
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + make_interval(secs => $10))",
        state_hash,
        provider,
        flow.pkce_verifier,
        flow.session_id,
        flow.project_id,
        flow.source_id,
        flow.kind,
        flow.next_path,
        flow.picker,
        lifetime_seconds
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn take_flow(
    db: &PgPool,
    state_hash: &[u8],
    provider: &str,
) -> Result<Option<SourceFlow>, sqlx::Error> {
    sqlx::query_as!(
        SourceFlow,
        "DELETE FROM source_oauth_flows
         WHERE state_hash = $1 AND provider = $2 AND expires_at > now()
         RETURNING pkce_verifier, session_id, project_id, source_id, kind, next_path, picker",
        state_hash,
        provider
    )
    .fetch_optional(db)
    .await
}

pub struct RunnerKeys {
    pub signing_key: Vec<u8>,
    pub sealing_key: Vec<u8>,
}

pub async fn runner_keys(db: &PgPool, runner_id: Uuid) -> Result<Option<RunnerKeys>, sqlx::Error> {
    let row = sqlx::query!(
        "SELECT signing_key, sealing_key
         FROM runners
         WHERE id = $1 AND paired_at IS NOT NULL AND revoked_at IS NULL",
        runner_id
    )
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|r| {
        Some(RunnerKeys {
            signing_key: r.signing_key?,
            sealing_key: r.sealing_key?,
        })
    }))
}

pub struct OwnedOAuthSource {
    pub project_id: Uuid,
    pub kind: String,
}

pub async fn refresh_source_owner(
    db: &PgPool,
    source_id: Uuid,
    runner_id: Uuid,
) -> Result<Option<OwnedOAuthSource>, sqlx::Error> {
    sqlx::query_as!(
        OwnedOAuthSource,
        "SELECT s.project_id, s.kind
         FROM sources s
         JOIN runners r ON r.id = s.runner_id
         WHERE s.id = $1
           AND s.runner_id = $2
           AND r.paired_at IS NOT NULL
           AND r.revoked_at IS NULL",
        source_id,
        runner_id
    )
    .fetch_optional(db)
    .await
}

pub async fn session_user(
    db: &PgPool,
    session_id: Uuid,
    token_hash: &[u8],
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT user_id FROM sessions WHERE id = $1 AND token_hash = $2 AND expires_at > now()",
        session_id,
        token_hash
    )
    .fetch_optional(db)
    .await
}
