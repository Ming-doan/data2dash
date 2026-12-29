//! PostgreSQL catalog discovery using system catalogs and optimizer statistics only.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use data2dash_protocol::sources::{
    CanonicalType, ConnectorErrorCode, DiscoverSummary, DiscoveredColumn, DiscoveredForeignKey,
    DiscoveredTable, TableKind,
};
use tokio_postgres::Transaction;

use super::{
    PostgresConfig, TlsMode, require_password,
    tls::{self, DEFAULT_CONNECT_TIMEOUT, map_driver_error},
    tls_disabled_warning, warnings,
};
use crate::connectors::{ConnectorContext, ConnectorError, DiscoverSink};

const DISCOVER_TIMEOUT: Duration = Duration::from_secs(120);

const TABLES_QUERY: &str = "
SELECT
    c.oid,
    current_database() AS database_name,
    n.nspname AS schema_name,
    c.relname AS table_name,
    c.relkind::text AS relkind,
    CASE
        WHEN c.relkind = 'p' AND c.reltuples < 0 THEN (
            SELECT SUM(ch.reltuples)::bigint
            FROM pg_partition_tree(c.oid) part
            JOIN pg_class ch ON ch.oid = part.relid
            WHERE part.isleaf AND ch.reltuples >= 0
        )
        WHEN c.reltuples >= 0 THEN c.reltuples::bigint
        ELSE NULL
    END AS row_estimate,
    obj_description(c.oid, 'pg_class') AS comment
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
  AND n.nspname NOT LIKE 'pg_toast%'
  AND n.nspname NOT LIKE 'pg_temp%'
  AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
  AND NOT c.relispartition
  AND has_schema_privilege(current_user, n.oid, 'USAGE')
  AND (
      has_table_privilege(current_user, c.oid, 'SELECT')
      OR has_any_column_privilege(current_user, c.oid, 'SELECT')
  )
ORDER BY n.nspname, c.relname
";

const COLUMNS_QUERY: &str = "
WITH RECURSIVE type_base AS (
    SELECT
        t.oid AS orig_oid,
        t.oid AS cur_oid,
        t.typtype,
        t.typname,
        t.typelem,
        t.typlen,
        t.typbasetype,
        0 AS depth
    FROM pg_type t
    UNION ALL
    SELECT
        tb.orig_oid,
        bt.oid AS cur_oid,
        bt.typtype,
        bt.typname,
        bt.typelem,
        bt.typlen,
        bt.typbasetype,
        tb.depth + 1
    FROM type_base tb
    JOIN pg_type bt ON bt.oid = tb.typbasetype
    WHERE tb.typtype = 'd' AND tb.typbasetype <> 0 AND tb.depth < 16
),
resolved_type AS (
    SELECT DISTINCT ON (orig_oid)
        orig_oid,
        typtype::text AS typtype,
        typname,
        (typelem <> 0 AND typlen = -1) AS is_array
    FROM type_base
    ORDER BY orig_oid, depth DESC
),
pk_cols AS (
    SELECT
        i.indrelid,
        u.attnum,
        u.ord::smallint AS pk_pos
    FROM pg_index i
    CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS u(attnum, ord)
    WHERE i.indisprimary AND i.indisvalid AND u.ord <= i.indnkeyatts
),
indexed_cols AS (
    SELECT DISTINCT
        i.indrelid,
        u.attnum
    FROM pg_index i
    CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS u(attnum, ord)
    WHERE i.indisvalid AND u.ord <= i.indnkeyatts
)
SELECT
    c.oid AS table_oid,
    a.attname AS column_name,
    ROW_NUMBER() OVER (PARTITION BY c.oid ORDER BY a.attnum)::int4 AS ordinal_position,
    format_type(a.atttypid, a.atttypmod) AS data_type,
    rt.typtype,
    rt.typname,
    rt.is_array,
    NOT a.attnotnull AS nullable,
    (pk.pk_pos IS NOT NULL) AS is_primary_key,
    pk.pk_pos AS primary_key_position,
    (ix.attnum IS NOT NULL) AS is_indexed,
    col_description(c.oid, a.attnum) AS comment
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_attribute a ON a.attrelid = c.oid
LEFT JOIN resolved_type rt ON rt.orig_oid = a.atttypid
LEFT JOIN pk_cols pk ON pk.indrelid = c.oid AND pk.attnum = a.attnum
LEFT JOIN indexed_cols ix ON ix.indrelid = c.oid AND ix.attnum = a.attnum
WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
  AND n.nspname NOT LIKE 'pg_toast%'
  AND n.nspname NOT LIKE 'pg_temp%'
  AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
  AND NOT c.relispartition
  AND has_schema_privilege(current_user, n.oid, 'USAGE')
  AND (
      has_table_privilege(current_user, c.oid, 'SELECT')
      OR has_any_column_privilege(current_user, c.oid, 'SELECT')
  )
  AND a.attnum > 0
  AND NOT a.attisdropped
  AND (
      has_table_privilege(current_user, c.oid, 'SELECT')
      OR has_column_privilege(current_user, c.oid, a.attnum, 'SELECT')
  )
ORDER BY c.oid, a.attnum
";

const FOREIGN_KEYS_QUERY: &str = "
SELECT
    con.conrelid AS from_table_oid,
    con.conname AS constraint_name,
    array_agg(fa.attname ORDER BY u.ord) AS from_columns,
    current_database() AS to_database,
    tn.nspname AS to_schema,
    tc.relname AS to_table,
    array_agg(ta.attname ORDER BY u.ord) AS to_columns
FROM pg_constraint con
JOIN pg_class fc ON fc.oid = con.conrelid
JOIN pg_namespace fn ON fn.oid = fc.relnamespace
JOIN pg_class tc ON tc.oid = con.confrelid
JOIN pg_namespace tn ON tn.oid = tc.relnamespace
CROSS JOIN LATERAL unnest(con.conkey, con.confkey) WITH ORDINALITY AS u(from_att, to_att, ord)
JOIN pg_attribute fa ON fa.attrelid = con.conrelid AND fa.attnum = u.from_att
JOIN pg_attribute ta ON ta.attrelid = con.confrelid AND ta.attnum = u.to_att
WHERE con.contype = 'f'
  AND con.conparentid = 0
  AND fn.nspname NOT IN ('pg_catalog', 'information_schema')
  AND fn.nspname NOT LIKE 'pg_toast%'
  AND fn.nspname NOT LIKE 'pg_temp%'
  AND fc.relkind IN ('r', 'p', 'v', 'm', 'f')
  AND NOT fc.relispartition
  AND has_schema_privilege(current_user, fn.oid, 'USAGE')
  AND (
      has_table_privilege(current_user, fc.oid, 'SELECT')
      OR has_any_column_privilege(current_user, fc.oid, 'SELECT')
  )
  AND has_schema_privilege(current_user, tn.oid, 'USAGE')
GROUP BY con.conrelid, con.confrelid, con.conname, tn.nspname, tc.relname
HAVING bool_and(
    (
        has_table_privilege(current_user, con.conrelid, 'SELECT')
        OR has_column_privilege(current_user, con.conrelid, u.from_att, 'SELECT')
    )
    AND (
        has_table_privilege(current_user, con.confrelid, 'SELECT')
        OR has_column_privilege(current_user, con.confrelid, u.to_att, 'SELECT')
    )
)
ORDER BY con.conrelid, con.conname
";

pub async fn discover(
    ctx: &ConnectorContext<'_>,
    sink: &mut dyn DiscoverSink,
) -> Result<DiscoverSummary, ConnectorError> {
    let cfg = PostgresConfig::parse(ctx.config)?;
    let password = require_password(ctx)?;

    let deadline = tokio::time::Instant::now() + DISCOVER_TIMEOUT;
    let mut conn = tls::connect(&cfg, password, &ctx.cancel, DEFAULT_CONNECT_TIMEOUT).await?;
    let cancel_handle = conn.cancel_handle.clone();

    let run = async {
        let tx = tls::begin_read_only_tx(&mut conn.client, DISCOVER_TIMEOUT).await?;
        let mut all_warnings = warnings::collect_warnings(&tx).await?;
        if cfg.tls_mode == TlsMode::Disable {
            all_warnings.push(tls_disabled_warning());
        }

        let (tables, columns_by_table, fks_by_table) = load_catalog_metadata(&tx).await?;
        let _ = tx.rollback().await;
        Ok::<_, ConnectorError>((tables, columns_by_table, fks_by_table, all_warnings))
    };

    let (tables, mut columns_by_table, mut fks_by_table, all_warnings) = tokio::select! {
        res = run => res?,
        () = ctx.cancel.cancelled() => {
            cancel_handle.cancel().await;
            return Err(ConnectorError::cancelled());
        }
        () = tokio::time::sleep_until(deadline) => {
            cancel_handle.cancel().await;
            return Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "PostgreSQL catalog discovery timed out",
            ));
        }
    };

    let mut schemas = HashSet::new();
    let mut table_count = 0u64;
    let mut column_count = 0u64;

    for (oid, mut table) in tables {
        if ctx.cancel.is_cancelled() {
            return Err(ConnectorError::cancelled());
        }
        table.columns = columns_by_table.remove(&oid).unwrap_or_default();
        table.foreign_keys = fks_by_table.remove(&oid).unwrap_or_default();
        schemas.insert((table.database_name.clone(), table.schema_name.clone()));
        table_count += 1;
        column_count += table.columns.len() as u64;
        sink.push_table(table).await?;
    }

    Ok(DiscoverSummary {
        schema_count: schemas.len() as u64,
        table_count,
        column_count,
        warnings: all_warnings,
    })
}

type CatalogMetadata = (
    Vec<(u32, DiscoveredTable)>,
    HashMap<u32, Vec<DiscoveredColumn>>,
    HashMap<u32, Vec<DiscoveredForeignKey>>,
);

async fn load_catalog_metadata(tx: &Transaction<'_>) -> Result<CatalogMetadata, ConnectorError> {
    let table_rows = tx
        .query(TABLES_QUERY, &[])
        .await
        .map_err(|err| map_driver_error(&err))?;

    let mut tables = Vec::with_capacity(table_rows.len());
    for row in table_rows {
        let oid: u32 = row.get(0);
        let relkind: &str = row.get(4);
        let kind = match relkind {
            "v" => TableKind::View,
            "m" => TableKind::MaterializedView,
            _ => TableKind::Table,
        };
        tables.push((
            oid,
            DiscoveredTable {
                database_name: row.get(1),
                schema_name: row.get(2),
                name: row.get(3),
                kind,
                row_estimate: row.get(5),
                comment: row.get(6),
                columns: Vec::new(),
                foreign_keys: Vec::new(),
            },
        ));
    }

    let col_rows = tx
        .query(COLUMNS_QUERY, &[])
        .await
        .map_err(|err| map_driver_error(&err))?;

    let mut columns_by_table: HashMap<u32, Vec<DiscoveredColumn>> = HashMap::new();
    for row in col_rows {
        let table_oid: u32 = row.get(0);
        let typtype: Option<&str> = row.get(4);
        let typname: Option<&str> = row.get(5);
        let is_array: Option<bool> = row.get(6);
        let canonical_type =
            map_catalog_canonical_type(typtype, typname, is_array.unwrap_or(false));

        columns_by_table
            .entry(table_oid)
            .or_default()
            .push(DiscoveredColumn {
                name: row.get(1),
                ordinal_position: row.get(2),
                data_type: row.get(3),
                canonical_type,
                nullable: row.get(7),
                is_primary_key: row.get(8),
                primary_key_position: row.get(9),
                is_indexed: row.get(10),
                comment: row.get(11),
            });
    }

    let fk_rows = tx
        .query(FOREIGN_KEYS_QUERY, &[])
        .await
        .map_err(|err| map_driver_error(&err))?;

    let mut fks_by_table: HashMap<u32, Vec<DiscoveredForeignKey>> = HashMap::new();
    for row in fk_rows {
        let table_oid: u32 = row.get(0);
        fks_by_table
            .entry(table_oid)
            .or_default()
            .push(DiscoveredForeignKey {
                constraint_name: row.get(1),
                from_columns: row.get(2),
                to_database: row.get(3),
                to_schema: row.get(4),
                to_table: row.get(5),
                to_columns: row.get(6),
            });
    }

    Ok((tables, columns_by_table, fks_by_table))
}

#[must_use]
fn map_catalog_canonical_type(
    typtype: Option<&str>,
    typname: Option<&str>,
    is_array: bool,
) -> CanonicalType {
    if is_array {
        return CanonicalType::Array;
    }
    if typtype == Some("e") {
        return CanonicalType::Text;
    }
    match typname.unwrap_or("") {
        "bool" => CanonicalType::Boolean,
        "int2" | "int4" | "int8" | "oid" => CanonicalType::Int64,
        "float4" | "float8" => CanonicalType::Float64,
        "numeric" => CanonicalType::Decimal,
        "text" | "varchar" | "bpchar" | "name" | "citext" | "xml" | "char" => CanonicalType::Text,
        "date" => CanonicalType::Date,
        "time" | "timetz" => CanonicalType::Time,
        "timestamp" => CanonicalType::Timestamp,
        "timestamptz" => CanonicalType::TimestampTz,
        "uuid" => CanonicalType::Uuid,
        "json" | "jsonb" => CanonicalType::Json,
        "bytea" => CanonicalType::Binary,
        _ => CanonicalType::Unknown,
    }
}
