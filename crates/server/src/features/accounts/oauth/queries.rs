use sqlx::{PgConnection, PgExecutor, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

pub struct Flow {
    pub pkce_verifier: String,
    pub next_path: String,
    pub link_session_id: Option<Uuid>,
}

/// Also forgets the trips that nobody finished.
pub async fn add_flow(
    db: &PgPool,
    state_hash: &[u8],
    provider: &str,
    flow: Flow,
    lifetime_seconds: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH expired AS (DELETE FROM oauth_flows WHERE expires_at <= now())
         INSERT INTO oauth_flows
             (state_hash, provider, pkce_verifier, next_path, link_session_id, expires_at)
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6))",
        state_hash,
        provider,
        flow.pkce_verifier,
        flow.next_path,
        flow.link_session_id,
        lifetime_seconds
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Deletes a trip that is still good and returns it. Of two callbacks, only one gets it.
pub async fn take_flow(
    db: &PgPool,
    state_hash: &[u8],
    provider: &str,
) -> Result<Option<Flow>, sqlx::Error> {
    sqlx::query_as!(
        Flow,
        "DELETE FROM oauth_flows
         WHERE state_hash = $1 AND provider = $2 AND expires_at > now()
         RETURNING pkce_verifier, next_path, link_session_id",
        state_hash,
        provider
    )
    .fetch_optional(db)
    .await
}

pub async fn identity_owner(
    db: impl PgExecutor<'_>,
    provider: &str,
    subject: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT user_id FROM identities WHERE provider = $1 AND subject = $2",
        provider,
        subject
    )
    .fetch_optional(db)
    .await
}

/// Whether it was added. It is not when the provider ID has an account, or the account has a
/// login of this provider.
pub async fn add_identity(
    tx: &mut PgConnection,
    user_id: Uuid,
    provider: &str,
    subject: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "INSERT INTO identities (id, user_id, provider, subject) VALUES ($1, $2, $3, $4)
         ON CONFLICT DO NOTHING",
        Uuid::now_v7(),
        user_id,
        provider,
        subject
    )
    .execute(tx)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub struct LockedAccount {
    pub id: Uuid,
    pub confirmed: bool,
}

/// The account of the address, new or not, locked until the transaction ends. A transaction
/// that is not committed leaves no new account.
pub async fn lock_account_of(
    tx: &mut PgConnection,
    email: &str,
) -> Result<LockedAccount, sqlx::Error> {
    sqlx::query_as!(
        LockedAccount,
        r#"INSERT INTO users (id, email) VALUES ($1, $2)
           ON CONFLICT (email) DO UPDATE SET email = excluded.email
           RETURNING id, email_verified_at IS NOT NULL AS "confirmed!""#,
        Uuid::now_v7(),
        email
    )
    .fetch_one(tx)
    .await
}

pub async fn confirm_without_password(
    tx: &mut PgConnection,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE users SET email_verified_at = now() WHERE id = $1",
        user_id
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// The account of a live session with this token.
pub async fn session_owner(
    db: impl PgExecutor<'_>,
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

pub async fn session_is_younger(
    db: &PgPool,
    session_id: Uuid,
    seconds: f64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM sessions
           WHERE id = $1 AND created_at > now() - make_interval(secs => $2)) AS "young!""#,
        session_id,
        seconds
    )
    .fetch_one(db)
    .await
}

/// Locks the account, so that changes of its login methods happen one after the other. Returns
/// whether it has a password.
pub async fn lock_user(tx: &mut PgConnection, user_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT password_hash IS NOT NULL AS "password!" FROM users WHERE id = $1
           FOR NO KEY UPDATE"#,
        user_id
    )
    .fetch_one(tx)
    .await
}

pub struct IdentityEntry {
    pub provider: String,
    pub created_at: OffsetDateTime,
}

pub async fn list_identities(
    db: &PgPool,
    user_id: Uuid,
) -> Result<Vec<IdentityEntry>, sqlx::Error> {
    sqlx::query_as!(
        IdentityEntry,
        "SELECT provider, created_at FROM identities WHERE user_id = $1 ORDER BY provider",
        user_id
    )
    .fetch_all(db)
    .await
}

/// Whether the account had a login of this provider.
pub async fn delete_identity(
    tx: &mut PgConnection,
    user_id: Uuid,
    provider: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "DELETE FROM identities WHERE user_id = $1 AND provider = $2",
        user_id,
        provider
    )
    .execute(tx)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn has_identity_among(
    tx: &mut PgConnection,
    user_id: Uuid,
    providers: &[String],
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM identities
           WHERE user_id = $1 AND provider = ANY($2)) AS "found!""#,
        user_id,
        providers
    )
    .fetch_one(tx)
    .await
}
