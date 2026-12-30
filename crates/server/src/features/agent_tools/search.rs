use data2dash_protocol::{
    agent_tools::{AgentColumnMatch, AgentDescribedColumn, AgentDescribedTable, AgentForeignKey},
    sources::CanonicalType,
};
use sqlx::PgPool;
use uuid::Uuid;

const DEFAULT_SEARCH_LIMIT: usize = 50;
const MAX_SEARCH_LIMIT: usize = 100;
const MAX_SEARCH_TOKENS: usize = 8;
const MAX_SEARCH_CHARS: usize = 200;
const MAX_DESCRIBE_TABLES: usize = 20;

fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Tokenizes a search query into `%escaped%` ILIKE patterns (up to 8 words).
pub(super) fn tokenize_patterns(query: &str) -> Vec<String> {
    query
        .trim()
        .chars()
        .take(MAX_SEARCH_CHARS)
        .collect::<String>()
        .split(|c: char| c.is_whitespace() || c == '.' || c == ',')
        .filter(|tok| !tok.is_empty())
        .take(MAX_SEARCH_TOKENS)
        .map(|tok| format!("%{}%", escape_like(tok)))
        .collect()
}

fn parse_canonical_type(raw: &str) -> CanonicalType {
    match raw {
        "boolean" => CanonicalType::Boolean,
        "int64" => CanonicalType::Int64,
        "uint64" => CanonicalType::Uint64,
        "float64" => CanonicalType::Float64,
        "decimal" => CanonicalType::Decimal,
        "text" => CanonicalType::Text,
        "date" => CanonicalType::Date,
        "time" => CanonicalType::Time,
        "timestamp" => CanonicalType::Timestamp,
        "timestamp_tz" => CanonicalType::TimestampTz,
        "uuid" => CanonicalType::Uuid,
        "json" => CanonicalType::Json,
        "binary" => CanonicalType::Binary,
        "array" => CanonicalType::Array,
        _ => CanonicalType::Unknown,
    }
}

/// Multi-word case-insensitive search over catalog table/column names and descriptions.
pub(super) async fn search_columns(
    db: &PgPool,
    project_id: Uuid,
    source_id: Option<Uuid>,
    query: &str,
    limit: Option<u32>,
) -> Result<(Vec<AgentColumnMatch>, bool), sqlx::Error> {
    let patterns = tokenize_patterns(query);
    if patterns.is_empty() {
        return Ok((Vec::new(), false));
    }

    let capped_limit = limit
        .map(|n| usize::try_from(n).unwrap_or(MAX_SEARCH_LIMIT))
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);
    let fetch_limit = i64::try_from(capped_limit + 1).unwrap_or(101);

    let rows = sqlx::query!(
        r#"SELECT src.id AS source_id,
                  src.name AS source_name,
                  s.database_name,
                  s.schema_name,
                  t.id AS table_id,
                  t.name AS table_name,
                  t.kind AS table_kind,
                  t.row_estimate,
                  COALESCE(t.user_description, t.source_comment) AS table_description,
                  c.name AS column_name,
                  c.data_type,
                  c.canonical_type,
                  c.nullable,
                  c.is_primary_key,
                  COALESCE(c.user_description, c.source_comment) AS column_description
           FROM sources src
           JOIN catalog_tables t ON t.source_id = src.id
           JOIN catalog_schemas s ON s.id = t.schema_id
           JOIN catalog_columns c ON c.table_id = t.id
           WHERE src.project_id = $1
             AND ($2::uuid IS NULL OR src.id = $2)
             AND NOT EXISTS (
                 SELECT 1
                 FROM unnest($3::text[]) AS kw(pat)
                 WHERE NOT (
                     t.name ILIKE kw.pat ESCAPE '\'
                     OR COALESCE(t.source_comment, '') ILIKE kw.pat ESCAPE '\'
                     OR COALESCE(t.user_description, '') ILIKE kw.pat ESCAPE '\'
                     OR c.name ILIKE kw.pat ESCAPE '\'
                     OR COALESCE(c.source_comment, '') ILIKE kw.pat ESCAPE '\'
                     OR COALESCE(c.user_description, '') ILIKE kw.pat ESCAPE '\'
                     OR s.schema_name ILIKE kw.pat ESCAPE '\'
                 )
             )
           ORDER BY src.name, s.database_name, s.schema_name, t.name, c.ordinal_position, c.id
           LIMIT $4"#,
        project_id,
        source_id,
        &patterns,
        fetch_limit
    )
    .fetch_all(db)
    .await?;

    let truncated = rows.len() > capped_limit;
    let matches = rows
        .into_iter()
        .take(capped_limit)
        .map(|row| AgentColumnMatch {
            source_id: row.source_id,
            source_name: row.source_name,
            database_name: row.database_name,
            schema_name: row.schema_name,
            table_id: row.table_id,
            table_name: row.table_name,
            table_kind: row.table_kind,
            row_estimate: row.row_estimate,
            table_description: row.table_description,
            column_name: row.column_name,
            data_type: row.data_type,
            canonical_type: parse_canonical_type(&row.canonical_type),
            nullable: row.nullable,
            is_primary_key: row.is_primary_key,
            column_description: row.column_description,
        })
        .collect();

    Ok((matches, truncated))
}

struct ParsedTableRef {
    database: Option<String>,
    schema: Option<String>,
    table: String,
}

fn parse_table_ref(raw: &str) -> Option<ParsedTableRef> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<String> = trimmed
        .split('.')
        .map(|part| part.trim().trim_matches('"').trim_matches('`').to_owned())
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [table] => Some(ParsedTableRef {
            database: None,
            schema: None,
            table: table.clone(),
        }),
        [schema, table] => Some(ParsedTableRef {
            database: None,
            schema: Some(schema.clone()),
            table: table.clone(),
        }),
        [database, schema, table] => Some(ParsedTableRef {
            database: Some(database.clone()),
            schema: Some(schema.clone()),
            table: table.clone(),
        }),
        _ => None,
    }
}

/// Fetches column and foreign-key details for named tables inside `project_id`.
pub(super) async fn describe_tables(
    db: &PgPool,
    project_id: Uuid,
    source_id: Option<Uuid>,
    tables: &[String],
) -> Result<Vec<AgentDescribedTable>, sqlx::Error> {
    let refs: Vec<ParsedTableRef> = tables
        .iter()
        .take(MAX_DESCRIBE_TABLES)
        .filter_map(|raw| parse_table_ref(raw))
        .collect();
    if refs.is_empty() {
        return Ok(Vec::new());
    }

    let candidate_tables = sqlx::query!(
        "SELECT t.id AS table_id,
                src.id AS source_id,
                src.name AS source_name,
                src.kind AS source_kind,
                s.database_name,
                s.schema_name,
                t.name AS table_name,
                t.kind AS table_kind,
                t.row_estimate,
                COALESCE(t.user_description, t.source_comment) AS description
         FROM sources src
         JOIN catalog_tables t ON t.source_id = src.id
         JOIN catalog_schemas s ON s.id = t.schema_id
         WHERE src.project_id = $1
           AND ($2::uuid IS NULL OR src.id = $2)
         ORDER BY src.name, s.database_name, s.schema_name, t.name, t.id",
        project_id,
        source_id
    )
    .fetch_all(db)
    .await?;

    let matched: Vec<_> = candidate_tables
        .into_iter()
        .filter(|row| {
            refs.iter().any(|r| {
                r.table.eq_ignore_ascii_case(&row.table_name)
                    && r.schema
                        .as_deref()
                        .is_none_or(|s| s.eq_ignore_ascii_case(&row.schema_name))
                    && r.database
                        .as_deref()
                        .is_none_or(|d| d.eq_ignore_ascii_case(&row.database_name))
            })
        })
        .take(MAX_DESCRIBE_TABLES)
        .collect();

    if matched.is_empty() {
        return Ok(Vec::new());
    }

    let table_ids: Vec<Uuid> = matched.iter().map(|t| t.table_id).collect();
    let columns = sqlx::query!(
        "SELECT table_id, name, data_type, canonical_type, nullable, is_primary_key, is_indexed,
                COALESCE(user_description, source_comment) AS description
         FROM catalog_columns
         WHERE table_id = ANY($1::uuid[])
         ORDER BY table_id, ordinal_position, id",
        &table_ids
    )
    .fetch_all(db)
    .await?;

    let foreign_keys = sqlx::query!(
        "SELECT from_table_id, constraint_name, from_columns, to_database, to_schema, to_table,
                to_columns
         FROM catalog_foreign_keys
         WHERE from_table_id = ANY($1::uuid[])
         ORDER BY from_table_id, constraint_name",
        &table_ids
    )
    .fetch_all(db)
    .await?;

    let mut result = Vec::with_capacity(matched.len());
    for table in matched {
        let cols = columns
            .iter()
            .filter(|c| c.table_id == table.table_id)
            .map(|c| AgentDescribedColumn {
                name: c.name.clone(),
                data_type: c.data_type.clone(),
                canonical_type: parse_canonical_type(&c.canonical_type),
                nullable: c.nullable,
                is_primary_key: c.is_primary_key,
                is_indexed: c.is_indexed,
                description: c.description.clone(),
            })
            .collect();

        let fks = foreign_keys
            .iter()
            .filter(|fk| fk.from_table_id == table.table_id)
            .map(|fk| AgentForeignKey {
                constraint_name: fk.constraint_name.clone(),
                from_columns: fk.from_columns.clone(),
                to_database: fk.to_database.clone(),
                to_schema: fk.to_schema.clone(),
                to_table: fk.to_table.clone(),
                to_columns: fk.to_columns.clone(),
            })
            .collect();

        result.push(AgentDescribedTable {
            source_id: table.source_id,
            source_name: table.source_name,
            source_kind: table.source_kind,
            database_name: table.database_name,
            schema_name: table.schema_name,
            table_name: table.table_name,
            table_kind: table.table_kind,
            row_estimate: table.row_estimate,
            description: table.description,
            columns: cols,
            foreign_keys: fks,
        });
    }

    Ok(result)
}
