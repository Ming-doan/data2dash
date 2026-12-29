use sqlx::{PgConnection, PgExecutor, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

/// What an email link is for.
#[derive(Clone, Copy)]
pub enum Purpose {
    /// Confirms the address of a new account.
    Confirm,
    Reset,
}

impl Purpose {
    fn name(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::Reset => "reset",
        }
    }
}

pub struct Account {
    pub id: Uuid,
    pub password_hash: Option<String>,
    pub confirmed: bool,
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub theme: Option<String>,
}

pub struct AccountSettingsRow {
    pub id: Uuid,
    pub email: String,
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub theme: Option<String>,
}

pub async fn find_account(db: &PgPool, email: &str) -> Result<Option<Account>, sqlx::Error> {
    sqlx::query_as!(
        Account,
        r#"SELECT id, password_hash, email_verified_at IS NOT NULL AS "confirmed!",
               display_name, language, theme
           FROM users WHERE email = $1"#,
        email
    )
    .fetch_optional(db)
    .await
}

/// Returns the account of the address, new or not.
pub async fn create_account(db: &PgPool, email: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO users (id, email) VALUES ($1, $2)
         ON CONFLICT (email) DO UPDATE SET email = excluded.email
         RETURNING id",
        Uuid::now_v7(),
        email
    )
    .fetch_one(db)
    .await
}

/// Also forgets the expired links of the account.
pub async fn add_token(
    db: &PgPool,
    token_hash: &[u8],
    user_id: Uuid,
    purpose: Purpose,
    lifetime_seconds: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH expired AS (DELETE FROM email_tokens WHERE user_id = $2 AND expires_at <= now())
         INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at)
         VALUES ($1, $2, $3, now() + make_interval(secs => $4))",
        token_hash,
        user_id,
        purpose.name(),
        lifetime_seconds
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Locks the account of a link, so that two links of one account are used one after the other.
pub async fn lock_token_owner(
    tx: &mut PgConnection,
    token_hash: &[u8],
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT users.id FROM users JOIN email_tokens ON email_tokens.user_id = users.id
         WHERE email_tokens.token_hash = $1
         FOR NO KEY UPDATE OF users",
        token_hash
    )
    .fetch_optional(tx)
    .await
}

/// Deletes a link that is still good, and says whether it was. Of two requests with one link,
/// only one gets it.
pub async fn take_token(
    tx: &mut PgConnection,
    token_hash: &[u8],
    purpose: Purpose,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "DELETE FROM email_tokens
         WHERE token_hash = $1 AND purpose = $2 AND expires_at > now()",
        token_hash,
        purpose.name()
    )
    .execute(tx)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn delete_tokens(tx: &mut PgConnection, user_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM email_tokens WHERE user_id = $1", user_id)
        .execute(tx)
        .await?;
    Ok(())
}

/// Returns the account details if it was still unconfirmed.
pub async fn confirm_account(
    tx: &mut PgConnection,
    user_id: Uuid,
    password_hash: &str,
) -> Result<Option<AccountSettingsRow>, sqlx::Error> {
    sqlx::query_as!(
        AccountSettingsRow,
        "UPDATE users SET email_verified_at = now(), password_hash = $2
         WHERE id = $1 AND email_verified_at IS NULL
         RETURNING id, email, display_name, language, theme",
        user_id,
        password_hash
    )
    .fetch_optional(tx)
    .await
}

pub async fn update_account_settings(
    db: &PgPool,
    user_id: Uuid,
    display_name: Option<Option<&str>>,
    language: Option<&str>,
    theme: Option<&str>,
    only_if_unset: bool,
) -> Result<Option<AccountSettingsRow>, sqlx::Error> {
    let set_display_name = display_name.is_some();
    let display_name_value = display_name.flatten();
    sqlx::query_as!(
        AccountSettingsRow,
        "UPDATE users
         SET display_name = CASE WHEN $2 THEN $3 ELSE display_name END,
             language = CASE WHEN $6 THEN COALESCE(language, $4) ELSE COALESCE($4, language) END,
             theme = CASE WHEN $6 THEN COALESCE(theme, $5) ELSE COALESCE($5, theme) END
         WHERE id = $1
         RETURNING id, email, display_name, language, theme",
        user_id,
        set_display_name,
        display_name_value,
        language,
        theme,
        only_if_unset
    )
    .fetch_optional(db)
    .await
}

pub async fn delete_user(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    expected_password_hash: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "DELETE FROM users WHERE id = $1 AND password_hash IS NOT DISTINCT FROM $2",
        user_id,
        expected_password_hash
    )
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn set_password(
    tx: &mut PgConnection,
    user_id: Uuid,
    password_hash: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE users SET password_hash = $2 WHERE id = $1",
        user_id,
        password_hash
    )
    .execute(tx)
    .await?;
    Ok(())
}

pub async fn password_of(db: &PgPool, user_id: Uuid) -> Result<Option<String>, sqlx::Error> {
    let hash = sqlx::query_scalar!("SELECT password_hash FROM users WHERE id = $1", user_id)
        .fetch_optional(db)
        .await?;
    Ok(hash.flatten())
}

/// Whether the password was still `old`.
pub async fn replace_password(
    tx: &mut PgConnection,
    user_id: Uuid,
    old: &str,
    new: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE users SET password_hash = $3 WHERE id = $1 AND password_hash = $2",
        user_id,
        old,
        new
    )
    .execute(tx)
    .await?;
    Ok(done.rows_affected() == 1)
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

pub struct NewSession<'a> {
    pub user_id: Uuid,
    pub token_hash: &'a [u8],
    pub user_agent: &'a str,
    pub lifetime_seconds: f64,
}

/// Creates a session unless the password changed since it was checked. The lock makes a running
/// password change finish first, so that no session survives it. Also forgets expired sessions.
pub async fn create_session(
    db: impl PgExecutor<'_>,
    session: NewSession<'_>,
    password_hash: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "WITH expired AS (DELETE FROM sessions WHERE user_id = $2 AND expires_at <= now())
         INSERT INTO sessions (id, user_id, token_hash, user_agent, expires_at)
         SELECT $1, id, $4, $5, now() + make_interval(secs => $6)
         FROM users WHERE id = $2 AND password_hash = $3
         FOR SHARE",
        Uuid::now_v7(),
        session.user_id,
        password_hash,
        session.token_hash,
        session.user_agent,
        session.lifetime_seconds
    )
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Creates a session unless the provider is no longer linked. The lock makes a running unlink
/// finish first, so that no session survives it. Also forgets expired sessions.
pub async fn create_identity_session(
    db: impl PgExecutor<'_>,
    session: NewSession<'_>,
    provider: &str,
    subject: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "WITH expired AS (DELETE FROM sessions WHERE user_id = $2 AND expires_at <= now())
         INSERT INTO sessions (id, user_id, token_hash, user_agent, expires_at)
         SELECT $1, user_id, $5, $6, now() + make_interval(secs => $7)
         FROM identities WHERE user_id = $2 AND provider = $3 AND subject = $4
         FOR SHARE",
        Uuid::now_v7(),
        session.user_id,
        provider,
        subject,
        session.token_hash,
        session.user_agent,
        session.lifetime_seconds
    )
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub struct LiveSession {
    pub id: Uuid,
    pub user_id: Uuid,
    pub email: String,
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub theme: Option<String>,
    /// Not renewed for a while.
    pub stale: bool,
}

pub async fn find_session(
    db: &PgPool,
    token_hash: &[u8],
    stale_after_seconds: f64,
) -> Result<Option<LiveSession>, sqlx::Error> {
    sqlx::query_as!(
        LiveSession,
        r#"SELECT sessions.id, sessions.user_id, users.email,
               users.display_name, users.language, users.theme,
               sessions.last_used_at < now() - make_interval(secs => $2) AS "stale!"
           FROM sessions JOIN users ON users.id = sessions.user_id
           WHERE sessions.token_hash = $1 AND sessions.expires_at > now()"#,
        token_hash,
        stale_after_seconds
    )
    .fetch_optional(db)
    .await
}

pub async fn renew_session(
    db: &PgPool,
    id: Uuid,
    lifetime_seconds: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE sessions SET last_used_at = now(), expires_at = now() + make_interval(secs => $2)
         WHERE id = $1",
        id,
        lifetime_seconds
    )
    .execute(db)
    .await?;
    Ok(())
}

/// The seconds that a session has left, or nothing when it has ended.
pub async fn session_seconds_left(db: &PgPool, id: Uuid) -> Result<Option<f64>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT extract(epoch FROM expires_at - now())::float8 AS "seconds!"
           FROM sessions WHERE id = $1 AND expires_at > now()"#,
        id
    )
    .fetch_optional(db)
    .await
}

pub struct SessionEntry {
    pub id: Uuid,
    pub user_agent: String,
    pub created_at: OffsetDateTime,
    pub last_used_at: OffsetDateTime,
}

pub async fn list_sessions(db: &PgPool, user_id: Uuid) -> Result<Vec<SessionEntry>, sqlx::Error> {
    sqlx::query_as!(
        SessionEntry,
        "SELECT id, user_agent, created_at, last_used_at FROM sessions
         WHERE user_id = $1 AND expires_at > now()
         ORDER BY last_used_at DESC, id DESC",
        user_id
    )
    .fetch_all(db)
    .await
}

/// Whether the account had this session.
pub async fn delete_session(db: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "DELETE FROM sessions WHERE id = $1 AND user_id = $2",
        id,
        user_id
    )
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn delete_session_by_token(
    db: &PgPool,
    token_hash: &[u8],
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "DELETE FROM sessions WHERE token_hash = $1 RETURNING id",
        token_hash
    )
    .fetch_optional(db)
    .await
}

/// Ends the sessions of an account, except `keep`, and returns their IDs.
pub async fn delete_sessions(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    keep: Option<Uuid>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "DELETE FROM sessions WHERE user_id = $1 AND id IS DISTINCT FROM $2 RETURNING id",
        user_id,
        keep
    )
    .fetch_all(db)
    .await
}
