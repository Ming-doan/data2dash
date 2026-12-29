use data2dash_protocol::identity::{Base64, PublicKeys};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::auth::{RunnerIdentity, Sighting};

pub struct RunnerRow {
    pub id: Uuid,
    pub name: String,
    pub created_at: OffsetDateTime,
    pub pairing_expires_at: OffsetDateTime,
    pub paired_at: Option<OffsetDateTime>,
    pub signing_key: Option<Vec<u8>>,
    pub sealing_key: Option<Vec<u8>>,
    pub sealing_key_signature: Option<Vec<u8>>,
    pub last_seen_at: Option<OffsetDateTime>,
    pub software: Option<String>,
    pub update_needed: bool,
}

/// Nothing when the account has `max` runners already. Two requests at the same moment can both
/// be the last one, which does no harm.
pub async fn create(
    db: &PgPool,
    account_id: Uuid,
    name: &str,
    code_hash: &[u8],
    code_seconds: f64,
    max: i64,
) -> Result<Option<RunnerRow>, sqlx::Error> {
    sqlx::query_as!(
        RunnerRow,
        "INSERT INTO runners (id, account_id, name, pairing_code_hash, pairing_expires_at)
         SELECT $1, $2, $3, $4, now() + make_interval(secs => $5)
         WHERE (SELECT count(*) FROM runners WHERE account_id = $2 AND revoked_at IS NULL) < $6
         RETURNING id, name, created_at, pairing_expires_at, paired_at, signing_key, sealing_key,
             sealing_key_signature, last_seen_at, software, update_needed",
        Uuid::now_v7(),
        account_id,
        name,
        code_hash,
        code_seconds,
        max
    )
    .fetch_optional(db)
    .await
}

pub async fn list(db: &PgPool, account_id: Uuid) -> Result<Vec<RunnerRow>, sqlx::Error> {
    sqlx::query_as!(
        RunnerRow,
        "SELECT id, name, created_at, pairing_expires_at, paired_at, signing_key, sealing_key,
             sealing_key_signature, last_seen_at, software, update_needed
         FROM runners WHERE account_id = $1 AND revoked_at IS NULL
         ORDER BY created_at, id",
        account_id
    )
    .fetch_all(db)
    .await
}

pub async fn rename(
    db: &PgPool,
    account_id: Uuid,
    id: Uuid,
    name: &str,
) -> Result<Option<RunnerRow>, sqlx::Error> {
    sqlx::query_as!(
        RunnerRow,
        "UPDATE runners SET name = $3
         WHERE id = $1 AND account_id = $2 AND revoked_at IS NULL
         RETURNING id, name, created_at, pairing_expires_at, paired_at, signing_key, sealing_key,
             sealing_key_signature, last_seen_at, software, update_needed",
        id,
        account_id,
        name
    )
    .fetch_optional(db)
    .await
}

/// Replaces the code of a runner that is not paired, and returns the end of the new one.
pub async fn renew_code(
    db: &PgPool,
    account_id: Uuid,
    id: Uuid,
    code_hash: &[u8],
    code_seconds: f64,
) -> Result<Option<OffsetDateTime>, sqlx::Error> {
    sqlx::query_scalar!(
        "UPDATE runners
         SET pairing_code_hash = $3, pairing_expires_at = now() + make_interval(secs => $4)
         WHERE id = $1 AND account_id = $2 AND revoked_at IS NULL AND paired_at IS NULL
         RETURNING pairing_expires_at",
        id,
        account_id,
        code_hash,
        code_seconds
    )
    .fetch_optional(db)
    .await
}

/// Whether the account has this runner.
pub async fn exists(db: &PgPool, account_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM runners WHERE id = $1 AND account_id = $2 AND revoked_at IS NULL
           ) AS "exists!""#,
        id,
        account_id
    )
    .fetch_one(db)
    .await
}

pub struct UsingProject {
    pub runner_id: Uuid,
    pub id: Uuid,
    pub name: String,
}

/// The projects of the account that use a runner: it is theirs, or holds one of their sources.
pub async fn projects_using(
    db: &PgPool,
    account_id: Uuid,
) -> Result<Vec<UsingProject>, sqlx::Error> {
    sqlx::query_as!(
        UsingProject,
        r#"SELECT used.runner_id AS "runner_id!", p.id, p.name
           FROM projects p
           JOIN (SELECT id AS project_id, runner_id FROM projects
                 UNION
                 SELECT project_id, runner_id FROM sources) used ON used.project_id = p.id
           WHERE p.owner_id = $1 AND used.runner_id IS NOT NULL
           ORDER BY p.name, p.id"#,
        account_id
    )
    .fetch_all(db)
    .await
}

/// Whether the account had this runner. A runner without keys is deleted. The row of a paired one
/// stays, so that its keys can never be paired again, and revoking it twice is fine. No project
/// keeps a runner that can never come back.
pub async fn revoke(db: &PgPool, account_id: Uuid, id: Uuid) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    // It waits for a pairing that is under way. Then it finds nothing, and the update does.
    let deleted = sqlx::query!(
        "DELETE FROM runners WHERE id = $1 AND account_id = $2 AND paired_at IS NULL",
        id,
        account_id
    )
    .execute(&mut *tx)
    .await?;
    if deleted.rows_affected() == 1 {
        tx.commit().await?;
        return Ok(true);
    }
    let done = sqlx::query!(
        "UPDATE runners SET revoked_at = coalesce(revoked_at, now())
         WHERE id = $1 AND account_id = $2",
        id,
        account_id
    )
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query!(
        "UPDATE projects SET runner_id = NULL, updated_at = now() WHERE runner_id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Uses up a code that is still good and registers the keys. Of two runners with one code, only
/// one gets it.
pub async fn pair(
    db: &PgPool,
    code_hash: &[u8],
    keys: &PublicKeys,
) -> Result<Option<RunnerIdentity>, sqlx::Error> {
    sqlx::query_as!(
        RunnerIdentity,
        "UPDATE runners
         SET paired_at = now(), signing_key = $2, sealing_key = $3, sealing_key_signature = $4
         WHERE pairing_code_hash = $1 AND paired_at IS NULL AND revoked_at IS NULL
             AND pairing_expires_at > now()
         RETURNING id AS runner_id, account_id",
        code_hash,
        &keys.signing_key.0,
        &keys.sealing_key.0,
        &keys.sealing_key_signature.0
    )
    .fetch_optional(db)
    .await
}

/// The runner that these keys were paired as with this code.
pub async fn find_pairing(
    db: &PgPool,
    code_hash: &[u8],
    keys: &PublicKeys,
) -> Result<Option<RunnerIdentity>, sqlx::Error> {
    sqlx::query_as!(
        RunnerIdentity,
        "SELECT id AS runner_id, account_id FROM runners
         WHERE pairing_code_hash = $1 AND signing_key = $2 AND sealing_key = $3
             AND revoked_at IS NULL",
        code_hash,
        &keys.signing_key.0,
        &keys.sealing_key.0
    )
    .fetch_optional(db)
    .await
}

pub struct PairedRunner {
    pub account_id: Uuid,
    pub signing_key: Base64<32>,
    pub revoked: bool,
}

pub async fn find_paired(db: &PgPool, id: Uuid) -> Result<Option<PairedRunner>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT account_id, signing_key AS "signing_key!", revoked_at IS NOT NULL AS "revoked!"
           FROM runners WHERE id = $1 AND signing_key IS NOT NULL"#,
        id
    )
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(PairedRunner {
            account_id: row.account_id,
            signing_key: key(&row.signing_key)?,
            revoked: row.revoked,
        })
    })
    .transpose()
}

/// Whether the runner is still paired. It waits for a revoke that has started.
pub async fn seen(db: &PgPool, id: Uuid, sighting: &Sighting<'_>) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE runners SET last_seen_at = now(), software = $2, update_needed = $3
         WHERE id = $1 AND revoked_at IS NULL",
        id,
        sighting.software,
        sighting.update_needed
    )
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The table checks the lengths, so an error means that somebody changed the table.
pub fn key<const N: usize>(bytes: &[u8]) -> Result<Base64<N>, sqlx::Error> {
    bytes
        .try_into()
        .map(Base64)
        .map_err(|_| sqlx::Error::Decode("a key has the wrong length".into()))
}
