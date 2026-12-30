use std::collections::{HashMap, HashSet};

use data2dash_protocol::sources::{DiscoveredTable, SourceWarning};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{search::CatalogMatch, selection::TableSelection};

pub const MAX_SOURCES_PER_PROJECT: i64 = 50;

pub struct SourceRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub runner_id: Uuid,
    pub name: String,
    pub kind: String,
    pub config: Value,
    pub warnings: Value,
    pub discovery_status: String,
    pub discovery_error_code: Option<String>,
    pub last_discovered_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

pub struct CatalogSchemaRow {
    pub id: Uuid,
    pub source_id: Uuid,
    pub database_name: String,
    pub schema_name: String,
}

pub struct CatalogTableRow {
    pub id: Uuid,
    pub source_id: Uuid,
    pub schema_id: Uuid,
    pub database_name: String,
    pub schema_name: String,
    pub name: String,
    pub kind: String,
    pub row_estimate: Option<i64>,
    pub source_comment: Option<String>,
    pub user_description: Option<String>,
    pub column_count: i64,
}

pub struct CatalogColumnRow {
    pub id: Uuid,
    pub table_id: Uuid,
    pub name: String,
    pub ordinal_position: i32,
    pub data_type: String,
    pub canonical_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub primary_key_position: Option<i16>,
    pub is_indexed: bool,
    pub source_comment: Option<String>,
    pub user_description: Option<String>,
}

pub struct PendingDeletionRow {
    pub id: Uuid,
    pub runner_id: Uuid,
    pub source_id: Uuid,
}

pub enum CreateSourceOutcome {
    Created(Box<SourceRow>),
    LimitReached,
    NameTaken,
    /// The project left the runner that checked the settings.
    RunnerChanged,
}

pub enum UpdateSourceOutcome {
    Updated(Box<SourceRow>),
    NotFound,
    NameTaken,
}

fn is_unique_violation(error: &sqlx::Error, constraint: &str) -> bool {
    match error {
        sqlx::Error::Database(db_err) => db_err.constraint() == Some(constraint),
        _ => false,
    }
}

pub async fn project_runner(
    db: &PgPool,
    project_id: Uuid,
    owner_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let row = sqlx::query!(
        "SELECT p.runner_id
         FROM projects p
         WHERE p.id = $1 AND p.owner_id = $2",
        project_id,
        owner_id
    )
    .fetch_optional(db)
    .await?;
    Ok(row.and_then(|r| r.runner_id))
}

pub async fn runner_owned_and_paired(
    db: &PgPool,
    runner_id: Uuid,
    account_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM runners
             WHERE id = $1
               AND account_id = $2
               AND paired_at IS NOT NULL
               AND revoked_at IS NULL
           ) AS "exists!""#,
        runner_id,
        account_id
    )
    .fetch_one(db)
    .await
}

pub async fn list_sources(db: &PgPool, project_id: Uuid) -> Result<Vec<SourceRow>, sqlx::Error> {
    sqlx::query_as!(
        SourceRow,
        "SELECT id, project_id, runner_id, name, kind, config, warnings,
                discovery_status, discovery_error_code, last_discovered_at,
                created_at, updated_at
         FROM sources
         WHERE project_id = $1
         ORDER BY created_at DESC, id DESC",
        project_id
    )
    .fetch_all(db)
    .await
}

pub async fn find_source(
    db: &PgPool,
    project_id: Uuid,
    source_id: Uuid,
) -> Result<Option<SourceRow>, sqlx::Error> {
    sqlx::query_as!(
        SourceRow,
        "SELECT id, project_id, runner_id, name, kind, config, warnings,
                discovery_status, discovery_error_code, last_discovered_at,
                created_at, updated_at
         FROM sources
         WHERE id = $1 AND project_id = $2",
        source_id,
        project_id
    )
    .fetch_optional(db)
    .await
}

pub async fn source_name_taken(
    db: &PgPool,
    project_id: Uuid,
    exclude_source_id: Uuid,
    name: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM sources
             WHERE project_id = $1 AND name = $2 AND id <> $3
           ) AS "exists!""#,
        project_id,
        name,
        exclude_source_id
    )
    .fetch_one(db)
    .await
}

pub async fn create_source(
    db: &PgPool,
    id: Uuid,
    project_id: Uuid,
    runner_id: Uuid,
    name: &str,
    kind: &str,
    config: &Value,
) -> Result<CreateSourceOutcome, sqlx::Error> {
    let mut tx = db.begin().await?;
    // The runner before the project, in the order of a revoke and of a deleted account.
    sqlx::query!(
        "SELECT id FROM runners WHERE id = $1 FOR KEY SHARE",
        runner_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    // A change of the runner waits for the new source, and then finds it.
    let current = sqlx::query_scalar!(
        "SELECT runner_id FROM projects WHERE id = $1 FOR SHARE",
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if current.flatten() != Some(runner_id) {
        return Ok(CreateSourceOutcome::RunnerChanged);
    }
    let res = sqlx::query_as!(
        SourceRow,
        "INSERT INTO sources (id, project_id, runner_id, name, kind, config)
         SELECT $1, $2, $3, $4, $5, $6
         WHERE (SELECT count(*) FROM sources WHERE project_id = $2) < $7
         RETURNING id, project_id, runner_id, name, kind, config, warnings,
                   discovery_status, discovery_error_code, last_discovered_at,
                   created_at, updated_at",
        id,
        project_id,
        runner_id,
        name,
        kind,
        config,
        MAX_SOURCES_PER_PROJECT
    )
    .fetch_optional(&mut *tx)
    .await;
    if res.is_ok() {
        tx.commit().await?;
    }

    match res {
        Ok(Some(row)) => Ok(CreateSourceOutcome::Created(Box::new(row))),
        Ok(None) => Ok(CreateSourceOutcome::LimitReached),
        Err(err) if is_unique_violation(&err, "sources_project_id_name_key") => {
            Ok(CreateSourceOutcome::NameTaken)
        }
        Err(err) => Err(err),
    }
}

pub async fn update_source(
    db: &PgPool,
    project_id: Uuid,
    source_id: Uuid,
    name: Option<&str>,
    config: Option<&Value>,
) -> Result<UpdateSourceOutcome, sqlx::Error> {
    let res = sqlx::query_as!(
        SourceRow,
        "UPDATE sources
         SET name = COALESCE($3, name),
             config = COALESCE($4, config),
             updated_at = now()
         WHERE id = $1 AND project_id = $2
         RETURNING id, project_id, runner_id, name, kind, config, warnings,
                   discovery_status, discovery_error_code, last_discovered_at,
                   created_at, updated_at",
        source_id,
        project_id,
        name,
        config
    )
    .fetch_optional(db)
    .await;

    match res {
        Ok(Some(row)) => Ok(UpdateSourceOutcome::Updated(Box::new(row))),
        Ok(None) => Ok(UpdateSourceOutcome::NotFound),
        Err(err) if is_unique_violation(&err, "sources_project_id_name_key") => {
            Ok(UpdateSourceOutcome::NameTaken)
        }
        Err(err) => Err(err),
    }
}

pub async fn delete_source_and_enqueue_secret(
    db: &PgPool,
    project_id: Uuid,
    source_id: Uuid,
) -> Result<Option<PendingDeletionRow>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let deleted = sqlx::query!(
        "DELETE FROM sources WHERE id = $1 AND project_id = $2 RETURNING runner_id",
        source_id,
        project_id
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(deleted) = deleted else {
        return Ok(None);
    };

    let row = sqlx::query_as!(
        PendingDeletionRow,
        "INSERT INTO pending_secret_deletions (id, runner_id, source_id)
         VALUES ($1, $2, $3)
         ON CONFLICT (runner_id, source_id) DO UPDATE SET id = pending_secret_deletions.id
         RETURNING id, runner_id, source_id",
        Uuid::now_v7(),
        deleted.runner_id,
        source_id
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some(row))
}

/// A password that a runner holds, or may still hold.
pub struct HeldSecret {
    pub runner_id: Uuid,
    pub source_id: Uuid,
}

/// Stops new sources on the runners of the account until the transaction ends.
pub async fn lock_runners(tx: &mut PgConnection, account_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM runners WHERE account_id = $1 FOR UPDATE",
        account_id
    )
    .fetch_all(tx)
    .await?;
    Ok(())
}

/// The passwords on the runners of the account: of its sources, and those queued for deletion.
pub async fn held_secrets(
    db: impl PgExecutor<'_>,
    account_id: Uuid,
) -> Result<Vec<HeldSecret>, sqlx::Error> {
    sqlx::query_as!(
        HeldSecret,
        r#"SELECT held.runner_id AS "runner_id!", held.source_id AS "source_id!"
           FROM (
               SELECT runner_id, id AS source_id FROM sources
               UNION
               SELECT runner_id, source_id FROM pending_secret_deletions
           ) AS held
           JOIN runners ON runners.id = held.runner_id
           WHERE runners.account_id = $1"#,
        account_id
    )
    .fetch_all(db)
    .await
}

pub async fn list_pending_deletions(
    db: &PgPool,
    runner_id: Uuid,
) -> Result<Vec<PendingDeletionRow>, sqlx::Error> {
    sqlx::query_as!(
        PendingDeletionRow,
        "SELECT id, runner_id, source_id
         FROM pending_secret_deletions
         WHERE runner_id = $1
         ORDER BY created_at, id",
        runner_id
    )
    .fetch_all(db)
    .await
}

pub async fn remove_pending_deletion(db: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM pending_secret_deletions WHERE id = $1", id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn mark_discovery_running(db: &PgPool, source_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE sources
         SET discovery_status = 'running',
             discovery_error_code = NULL,
             updated_at = now()
         WHERE id = $1",
        source_id
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_discovery_failed(
    db: &PgPool,
    source_id: Uuid,
    error_code: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE sources
         SET discovery_status = 'failed',
             discovery_error_code = $2,
             updated_at = now()
         WHERE id = $1",
        source_id,
        error_code
    )
    .execute(db)
    .await?;
    Ok(())
}

/// A discovery lives in the memory of the server, so at a start none can be running.
pub async fn fail_interrupted_discoveries(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE sources
         SET discovery_status = 'failed',
             discovery_error_code = 'discovery_interrupted',
             updated_at = now()
         WHERE discovery_status = 'running'"
    )
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Serialize)]
struct ForeignKeyInsert<'a> {
    id: Uuid,
    from_table_id: Uuid,
    constraint_name: &'a str,
    from_columns: &'a [String],
    to_database: &'a str,
    to_schema: &'a str,
    to_table: &'a str,
    to_columns: &'a [String],
}

/// Atomically replaces the discovered catalog for `source_id` in one transaction while preserving
/// existing UUIDs and `user_description` values on surviving tables and columns.
pub async fn upsert_catalog(
    db: &PgPool,
    source_id: Uuid,
    tables: &[DiscoveredTable],
    warnings: &[SourceWarning],
) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    // The lock keeps the user's choice of tables from changing until the catalog is written.
    let Some(source) = sqlx::query!(
        "SELECT table_selection FROM sources WHERE id = $1 FOR UPDATE",
        source_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let selection: Option<TableSelection> = source
        .table_selection
        .map(serde_json::from_value)
        .transpose()
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let tables: Vec<&DiscoveredTable> = tables
        .iter()
        .filter(|table| {
            selection
                .as_ref()
                .is_none_or(|chosen| chosen.includes(table))
        })
        .collect();

    // 1. Schemas
    let mut unique_schemas: Vec<(&str, &str)> = Vec::new();
    let mut seen_schemas: HashSet<(&str, &str)> = HashSet::new();
    for table in &tables {
        let key = (table.database_name.as_str(), table.schema_name.as_str());
        if seen_schemas.insert(key) {
            unique_schemas.push(key);
        }
    }

    let mut schema_ids: HashMap<(String, String), Uuid> =
        HashMap::with_capacity(unique_schemas.len());
    let mut surviving_schema_ids: Vec<Uuid> = Vec::with_capacity(unique_schemas.len());

    for chunk in unique_schemas.chunks(5_000) {
        let ids: Vec<Uuid> = (0..chunk.len()).map(|_| Uuid::now_v7()).collect();
        let source_ids = vec![source_id; chunk.len()];
        let db_names: Vec<String> = chunk.iter().map(|(d, _)| (*d).to_owned()).collect();
        let schema_names: Vec<String> = chunk.iter().map(|(_, s)| (*s).to_owned()).collect();

        let rows = sqlx::query!(
            "INSERT INTO catalog_schemas (id, source_id, database_name, schema_name)
             SELECT * FROM UNNEST($1::uuid[], $2::uuid[], $3::text[], $4::text[])
             ON CONFLICT (source_id, database_name, schema_name) DO UPDATE SET
                 updated_at = now()
             RETURNING id, database_name, schema_name",
            &ids,
            &source_ids,
            &db_names,
            &schema_names
        )
        .fetch_all(&mut *tx)
        .await?;

        for row in rows {
            surviving_schema_ids.push(row.id);
            schema_ids.insert((row.database_name, row.schema_name), row.id);
        }
    }

    sqlx::query!(
        "DELETE FROM catalog_schemas WHERE source_id = $1 AND NOT (id = ANY($2::uuid[]))",
        source_id,
        &surviving_schema_ids
    )
    .execute(&mut *tx)
    .await?;

    // 2. Tables (preserving `id` and `user_description`)
    let mut table_ids: HashMap<(Uuid, String), Uuid> = HashMap::with_capacity(tables.len());
    let mut surviving_table_ids: Vec<Uuid> = Vec::with_capacity(tables.len());

    for chunk in tables.chunks(5_000) {
        let mut ids = Vec::with_capacity(chunk.len());
        let mut source_ids = Vec::with_capacity(chunk.len());
        let mut chunk_schema_ids = Vec::with_capacity(chunk.len());
        let mut names = Vec::with_capacity(chunk.len());
        let mut kinds = Vec::with_capacity(chunk.len());
        let mut row_estimates: Vec<Option<i64>> = Vec::with_capacity(chunk.len());
        let mut comments: Vec<Option<String>> = Vec::with_capacity(chunk.len());

        for table in chunk {
            let sid = schema_ids
                .get(&(table.database_name.clone(), table.schema_name.clone()))
                .copied()
                .expect("schema was upserted");
            ids.push(Uuid::now_v7());
            source_ids.push(source_id);
            chunk_schema_ids.push(sid);
            names.push(table.name.clone());
            kinds.push(table.kind.as_str().to_owned());
            row_estimates.push(table.row_estimate);
            comments.push(table.comment.clone());
        }

        let rows = sqlx::query!(
            "INSERT INTO catalog_tables (
                 id, source_id, schema_id, name, kind, row_estimate, source_comment
             )
             SELECT * FROM UNNEST(
                 $1::uuid[], $2::uuid[], $3::uuid[], $4::text[],
                 $5::text[], $6::bigint[], $7::text[]
             )
             ON CONFLICT (schema_id, name) DO UPDATE SET
                 kind = EXCLUDED.kind,
                 row_estimate = EXCLUDED.row_estimate,
                 source_comment = EXCLUDED.source_comment,
                 updated_at = now()
             RETURNING id, schema_id, name",
            &ids,
            &source_ids,
            &chunk_schema_ids,
            &names,
            &kinds,
            &row_estimates as &[Option<i64>],
            &comments as &[Option<String>]
        )
        .fetch_all(&mut *tx)
        .await?;

        for row in rows {
            surviving_table_ids.push(row.id);
            table_ids.insert((row.schema_id, row.name), row.id);
        }
    }

    sqlx::query!(
        "DELETE FROM catalog_tables WHERE source_id = $1 AND NOT (id = ANY($2::uuid[]))",
        source_id,
        &surviving_table_ids
    )
    .execute(&mut *tx)
    .await?;

    // 3. Columns (preserving `id` and `user_description`)
    let total_columns: usize = tables.iter().map(|t| t.columns.len()).sum();
    let mut surviving_column_ids: Vec<Uuid> = Vec::with_capacity(total_columns);

    struct ColRow<'a> {
        table_id: Uuid,
        name: &'a str,
        ordinal_position: i32,
        data_type: &'a str,
        canonical_type: &'static str,
        nullable: bool,
        is_primary_key: bool,
        primary_key_position: Option<i16>,
        is_indexed: bool,
        comment: Option<&'a str>,
    }

    let mut all_cols: Vec<ColRow<'_>> = Vec::with_capacity(total_columns);
    for table in &tables {
        let sid = schema_ids
            .get(&(table.database_name.clone(), table.schema_name.clone()))
            .copied()
            .expect("schema was upserted");
        let tid = table_ids
            .get(&(sid, table.name.clone()))
            .copied()
            .expect("table was upserted");
        for col in &table.columns {
            all_cols.push(ColRow {
                table_id: tid,
                name: &col.name,
                ordinal_position: col.ordinal_position,
                data_type: &col.data_type,
                canonical_type: col.canonical_type.as_str(),
                nullable: col.nullable,
                is_primary_key: col.is_primary_key,
                primary_key_position: col.primary_key_position,
                is_indexed: col.is_indexed,
                comment: col.comment.as_deref(),
            });
        }
    }

    for chunk in all_cols.chunks(10_000) {
        let ids: Vec<Uuid> = (0..chunk.len()).map(|_| Uuid::now_v7()).collect();
        let table_id_vec: Vec<Uuid> = chunk.iter().map(|c| c.table_id).collect();
        let names: Vec<String> = chunk.iter().map(|c| c.name.to_owned()).collect();
        let ordinals: Vec<i32> = chunk.iter().map(|c| c.ordinal_position).collect();
        let data_types: Vec<String> = chunk.iter().map(|c| c.data_type.to_owned()).collect();
        let canonical_types: Vec<String> =
            chunk.iter().map(|c| c.canonical_type.to_owned()).collect();
        let nullables: Vec<bool> = chunk.iter().map(|c| c.nullable).collect();
        let pks: Vec<bool> = chunk.iter().map(|c| c.is_primary_key).collect();
        let pk_positions: Vec<Option<i16>> = chunk.iter().map(|c| c.primary_key_position).collect();
        let indexed: Vec<bool> = chunk.iter().map(|c| c.is_indexed).collect();
        let comments: Vec<Option<String>> =
            chunk.iter().map(|c| c.comment.map(str::to_owned)).collect();

        let returned_ids = sqlx::query_scalar!(
            "INSERT INTO catalog_columns (
                 id, table_id, name, ordinal_position, data_type, canonical_type,
                 nullable, is_primary_key, primary_key_position, is_indexed, source_comment
             )
             SELECT * FROM UNNEST(
                 $1::uuid[], $2::uuid[], $3::text[], $4::integer[], $5::text[],
                 $6::text[], $7::boolean[], $8::boolean[], $9::smallint[],
                 $10::boolean[], $11::text[]
             )
             ON CONFLICT (table_id, name) DO UPDATE SET
                 ordinal_position = EXCLUDED.ordinal_position,
                 data_type = EXCLUDED.data_type,
                 canonical_type = EXCLUDED.canonical_type,
                 nullable = EXCLUDED.nullable,
                 is_primary_key = EXCLUDED.is_primary_key,
                 primary_key_position = EXCLUDED.primary_key_position,
                 is_indexed = EXCLUDED.is_indexed,
                 source_comment = EXCLUDED.source_comment,
                 updated_at = now()
             RETURNING id",
            &ids,
            &table_id_vec,
            &names,
            &ordinals,
            &data_types,
            &canonical_types,
            &nullables,
            &pks,
            &pk_positions as &[Option<i16>],
            &indexed,
            &comments as &[Option<String>]
        )
        .fetch_all(&mut *tx)
        .await?;

        surviving_column_ids.extend(returned_ids);
    }

    if !surviving_table_ids.is_empty() {
        sqlx::query!(
            "DELETE FROM catalog_columns
             WHERE table_id = ANY($1::uuid[]) AND NOT (id = ANY($2::uuid[]))",
            &surviving_table_ids,
            &surviving_column_ids
        )
        .execute(&mut *tx)
        .await?;
    }

    // 4. Foreign keys
    sqlx::query!(
        "DELETE FROM catalog_foreign_keys WHERE source_id = $1",
        source_id
    )
    .execute(&mut *tx)
    .await?;

    let mut fk_records = Vec::new();
    for table in &tables {
        if table.foreign_keys.is_empty() {
            continue;
        }
        let sid = schema_ids
            .get(&(table.database_name.clone(), table.schema_name.clone()))
            .copied()
            .expect("schema was upserted");
        let tid = table_ids
            .get(&(sid, table.name.clone()))
            .copied()
            .expect("table was upserted");
        for fk in &table.foreign_keys {
            fk_records.push(ForeignKeyInsert {
                id: Uuid::now_v7(),
                from_table_id: tid,
                constraint_name: &fk.constraint_name,
                from_columns: &fk.from_columns,
                to_database: &fk.to_database,
                to_schema: &fk.to_schema,
                to_table: &fk.to_table,
                to_columns: &fk.to_columns,
            });
        }
    }

    for chunk in fk_records.chunks(5_000) {
        let payload = serde_json::to_value(chunk).expect("foreign keys serialize");
        sqlx::query!(
            "INSERT INTO catalog_foreign_keys (
                 id, source_id, from_table_id, constraint_name,
                 from_columns, to_database, to_schema, to_table, to_columns
             )
             SELECT
                 r.id,
                 $1,
                 r.from_table_id,
                 r.constraint_name,
                 ARRAY(SELECT jsonb_array_elements_text(r.from_columns)),
                 r.to_database,
                 r.to_schema,
                 r.to_table,
                 ARRAY(SELECT jsonb_array_elements_text(r.to_columns))
             FROM jsonb_to_recordset($2::jsonb) AS r(
                 id uuid,
                 from_table_id uuid,
                 constraint_name text,
                 from_columns jsonb,
                 to_database text,
                 to_schema text,
                 to_table text,
                 to_columns jsonb
             )
             ON CONFLICT (from_table_id, constraint_name) DO UPDATE SET
                 from_columns = EXCLUDED.from_columns,
                 to_database = EXCLUDED.to_database,
                 to_schema = EXCLUDED.to_schema,
                 to_table = EXCLUDED.to_table,
                 to_columns = EXCLUDED.to_columns",
            source_id,
            payload
        )
        .execute(&mut *tx)
        .await?;
    }

    // 5. Mark source succeeded
    let warnings_json = serde_json::to_value(warnings).expect("warnings serialize");
    sqlx::query!(
        "UPDATE sources
         SET discovery_status = 'succeeded',
             discovery_error_code = NULL,
             last_discovered_at = now(),
             warnings = $2,
             updated_at = now()
         WHERE id = $1",
        source_id,
        warnings_json
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

pub async fn list_schemas(
    db: &PgPool,
    source_id: Uuid,
) -> Result<Vec<CatalogSchemaRow>, sqlx::Error> {
    sqlx::query_as!(
        CatalogSchemaRow,
        "SELECT id, source_id, database_name, schema_name
         FROM catalog_schemas
         WHERE source_id = $1
         ORDER BY database_name, schema_name, id",
        source_id
    )
    .fetch_all(db)
    .await
}

pub async fn list_tables(
    db: &PgPool,
    source_id: Uuid,
    schema_id: Option<Uuid>,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<CatalogTableRow>, sqlx::Error> {
    let escaped_search = search.map(escape_like);
    sqlx::query_as!(
        CatalogTableRow,
        r#"SELECT t.id, t.source_id, t.schema_id, s.database_name, s.schema_name,
                  t.name, t.kind, t.row_estimate, t.source_comment, t.user_description,
                  (SELECT count(*) FROM catalog_columns c WHERE c.table_id = t.id) AS "column_count!"
           FROM catalog_tables t
           JOIN catalog_schemas s ON s.id = t.schema_id
           WHERE t.source_id = $1
             AND ($2::uuid IS NULL OR t.schema_id = $2)
             AND ($3::text IS NULL OR t.name ILIKE '%' || $3 || '%' ESCAPE '\')
           ORDER BY s.database_name, s.schema_name, t.name, t.id
           LIMIT $4 OFFSET $5"#,
        source_id,
        schema_id,
        escaped_search,
        limit,
        offset
    )
    .fetch_all(db)
    .await
}

pub async fn find_table(
    db: &PgPool,
    source_id: Uuid,
    table_id: Uuid,
) -> Result<Option<CatalogTableRow>, sqlx::Error> {
    sqlx::query_as!(
        CatalogTableRow,
        r#"SELECT t.id, t.source_id, t.schema_id, s.database_name, s.schema_name,
                  t.name, t.kind, t.row_estimate, t.source_comment, t.user_description,
                  (SELECT count(*) FROM catalog_columns c WHERE c.table_id = t.id) AS "column_count!"
           FROM catalog_tables t
           JOIN catalog_schemas s ON s.id = t.schema_id
           WHERE t.id = $1 AND t.source_id = $2"#,
        table_id,
        source_id
    )
    .fetch_optional(db)
    .await
}

/// Tables and columns of the project whose name holds the text. Tables come first.
pub(super) async fn search_catalog(
    db: &PgPool,
    project_id: Uuid,
    text: &str,
    limit: i64,
) -> Result<Vec<CatalogMatch>, sqlx::Error> {
    let pattern = format!("%{}%", escape_like(text));
    sqlx::query_as!(
        CatalogMatch,
        r#"SELECT m.source_id AS "source_id!", m.schema_id AS "schema_id!",
                  m.database_name AS "database_name!", m.schema_name AS "schema_name!",
                  m.table_id AS "table_id!", m.table_name AS "table_name!",
                  m.table_kind AS "table_kind!", m.column_id AS "column_id?",
                  m.column_name AS "column_name?"
           FROM (
               SELECT src.name AS source_name, t.source_id, t.schema_id, s.database_name,
                      s.schema_name, t.id AS table_id, t.name AS table_name, t.kind AS table_kind,
                      NULL::uuid AS column_id, NULL::text AS column_name, 0 AS position
               FROM sources src
               JOIN catalog_tables t ON t.source_id = src.id
               JOIN catalog_schemas s ON s.id = t.schema_id
               WHERE src.project_id = $1 AND t.name ILIKE $2 ESCAPE '\'
               UNION ALL
               SELECT src.name, t.source_id, t.schema_id, s.database_name,
                      s.schema_name, t.id, t.name, t.kind, c.id, c.name, c.ordinal_position
               FROM sources src
               JOIN catalog_tables t ON t.source_id = src.id
               JOIN catalog_schemas s ON s.id = t.schema_id
               JOIN catalog_columns c ON c.table_id = t.id
               WHERE src.project_id = $1 AND c.name ILIKE $2 ESCAPE '\'
           ) m
           ORDER BY (m.column_id IS NOT NULL), m.source_name, m.database_name, m.schema_name,
                    m.table_name, m.table_id, m.position
           LIMIT $3"#,
        project_id,
        pattern,
        limit
    )
    .fetch_all(db)
    .await
}

fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub async fn table_exists(
    db: &PgPool,
    source_id: Uuid,
    table_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM catalog_tables WHERE id = $1 AND source_id = $2
           ) AS "exists!""#,
        table_id,
        source_id
    )
    .fetch_one(db)
    .await
}

pub async fn list_columns(
    db: &PgPool,
    source_id: Uuid,
    table_id: Uuid,
) -> Result<Vec<CatalogColumnRow>, sqlx::Error> {
    sqlx::query_as!(
        CatalogColumnRow,
        "SELECT c.id, c.table_id, c.name, c.ordinal_position, c.data_type, c.canonical_type,
                c.nullable, c.is_primary_key, c.primary_key_position, c.is_indexed,
                c.source_comment, c.user_description
         FROM catalog_columns c
         JOIN catalog_tables t ON t.id = c.table_id
         WHERE c.table_id = $1 AND t.source_id = $2
         ORDER BY c.ordinal_position, c.id",
        table_id,
        source_id
    )
    .fetch_all(db)
    .await
}

pub async fn update_table_description(
    db: &PgPool,
    source_id: Uuid,
    table_id: Uuid,
    description: Option<&str>,
) -> Result<Option<CatalogTableRow>, sqlx::Error> {
    sqlx::query_as!(
        CatalogTableRow,
        r#"UPDATE catalog_tables t
           SET user_description = $3, updated_at = now()
           FROM catalog_schemas s
           WHERE t.id = $1 AND t.source_id = $2 AND s.id = t.schema_id
           RETURNING t.id, t.source_id, t.schema_id, s.database_name, s.schema_name,
                     t.name, t.kind, t.row_estimate, t.source_comment, t.user_description,
                     (SELECT count(*) FROM catalog_columns c WHERE c.table_id = t.id) AS "column_count!""#,
        table_id,
        source_id,
        description
    )
    .fetch_optional(db)
    .await
}

pub async fn update_column_description(
    db: &PgPool,
    source_id: Uuid,
    column_id: Uuid,
    description: Option<&str>,
) -> Result<Option<CatalogColumnRow>, sqlx::Error> {
    sqlx::query_as!(
        CatalogColumnRow,
        "UPDATE catalog_columns c
         SET user_description = $3, updated_at = now()
         FROM catalog_tables t
         WHERE c.id = $1 AND c.table_id = t.id AND t.source_id = $2
         RETURNING c.id, c.table_id, c.name, c.ordinal_position, c.data_type, c.canonical_type,
                   c.nullable, c.is_primary_key, c.primary_key_position, c.is_indexed,
                   c.source_comment, c.user_description",
        column_id,
        source_id,
        description
    )
    .fetch_optional(db)
    .await
}
