use std::collections::{BTreeMap, HashMap, HashSet};

use data2dash_protocol::sources::{
    DiscoverSummary, DiscoveredColumn, DiscoveredForeignKey, DiscoveredTable, SourceWarning,
    TableKind,
};
use mysql_async::{Conn, Row, prelude::Queryable};

use super::{
    config::MysqlConfig,
    paging,
    session::{ServerKind, map_driver_error},
    types::map_discovered_canonical_type,
    warnings::collect_warnings,
};
use crate::connectors::{ConnectorContext, ConnectorError, DiscoverSink};

#[derive(Default)]
struct FkAccum {
    from_columns: Vec<String>,
    to_database: String,
    to_table: String,
    to_columns: Vec<String>,
}

pub async fn discover_catalog(
    conn: &mut Conn,
    config: &MysqlConfig,
    kind: ServerKind,
    ctx: &ConnectorContext<'_>,
    sink: &mut dyn DiscoverSink,
) -> Result<DiscoverSummary, ConnectorError> {
    conn.query_drop("START TRANSACTION READ ONLY")
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?;

    let result = discover_inside_tx(conn, config, kind, ctx, sink).await;

    let _ = conn.query_drop("ROLLBACK").await;
    result
}

async fn discover_inside_tx(
    conn: &mut Conn,
    config: &MysqlConfig,
    kind: ServerKind,
    ctx: &ConnectorContext<'_>,
    sink: &mut dyn DiscoverSink,
) -> Result<DiscoverSummary, ConnectorError> {
    let db_filter = config.database.as_deref();

    let tables_rows: Vec<Row> = if let Some(db) = db_filter {
        conn.exec(
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS, TABLE_COMMENT
             FROM information_schema.TABLES
             WHERE TABLE_SCHEMA = ?
               AND TABLE_TYPE IN ('BASE TABLE', 'VIEW', 'SYSTEM VERSIONED')
             ORDER BY TABLE_SCHEMA, TABLE_NAME",
            (db,),
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    } else {
        conn.query(
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS, TABLE_COMMENT
             FROM information_schema.TABLES
             WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')
               AND TABLE_TYPE IN ('BASE TABLE', 'VIEW', 'SYSTEM VERSIONED')
             ORDER BY TABLE_SCHEMA, TABLE_NAME",
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    };

    let cols_rows: Vec<Row> = if let Some(db) = db_filter {
        conn.exec(
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, ORDINAL_POSITION,
                    COLUMN_TYPE, DATA_TYPE, CHARACTER_SET_NAME, IS_NULLABLE,
                    COLUMN_KEY, COLUMN_COMMENT, CHARACTER_MAXIMUM_LENGTH
             FROM information_schema.COLUMNS
             WHERE TABLE_SCHEMA = ?
             ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
            (db,),
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    } else {
        conn.query(
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, ORDINAL_POSITION,
                    COLUMN_TYPE, DATA_TYPE, CHARACTER_SET_NAME, IS_NULLABLE,
                    COLUMN_KEY, COLUMN_COMMENT, CHARACTER_MAXIMUM_LENGTH
             FROM information_schema.COLUMNS
             WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')
             ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    };

    let stats_rows: Vec<Row> = if let Some(db) = db_filter {
        conn.exec(
            "SELECT * FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA = ?
             ORDER BY TABLE_SCHEMA, TABLE_NAME, INDEX_NAME <> 'PRIMARY', INDEX_NAME, SEQ_IN_INDEX",
            (db,),
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    } else {
        conn.query(
            "SELECT * FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')
             ORDER BY TABLE_SCHEMA, TABLE_NAME, INDEX_NAME <> 'PRIMARY', INDEX_NAME, SEQ_IN_INDEX",
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    };

    let kcu_rows: Vec<Row> = if let Some(db) = db_filter {
        conn.exec(
            "SELECT TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME, ORDINAL_POSITION,
                    REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME
             FROM information_schema.KEY_COLUMN_USAGE
             WHERE TABLE_SCHEMA = ?
               AND (CONSTRAINT_NAME = 'PRIMARY' OR REFERENCED_TABLE_NAME IS NOT NULL)
             ORDER BY TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION",
            (db,),
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    } else {
        conn.query(
            "SELECT TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME, ORDINAL_POSITION,
                    REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME
             FROM information_schema.KEY_COLUMN_USAGE
             WHERE TABLE_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')
               AND (CONSTRAINT_NAME = 'PRIMARY' OR REFERENCED_TABLE_NAME IS NOT NULL)
             ORDER BY TABLE_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION",
        )
        .await
        .map_err(|e| map_driver_error(e, ctx.cancel.is_cancelled()))?
    };

    let mut index_parts: HashMap<(String, String), Vec<paging::IndexPart>> = HashMap::new();
    for row in stats_rows {
        let table = |name: &str| row.get::<Option<String>, &str>(name).flatten();
        let key = (
            table("TABLE_SCHEMA").unwrap_or_default(),
            table("TABLE_NAME").unwrap_or_default(),
        );
        index_parts
            .entry(key)
            .or_default()
            .push(paging::IndexPart::read(&row));
    }

    let mut mariadb_json_cols: HashSet<(String, String, String)> = HashSet::new();
    if kind == ServerKind::MariaDb {
        let checks: Vec<Row> = if let Some(db) = db_filter {
            conn.exec(
                "SELECT CONSTRAINT_SCHEMA, TABLE_NAME, CHECK_CLAUSE
                 FROM information_schema.CHECK_CONSTRAINTS
                 WHERE CONSTRAINT_SCHEMA = ?",
                (db,),
            )
            .await
            .unwrap_or_default()
        } else {
            conn.query(
                "SELECT CONSTRAINT_SCHEMA, TABLE_NAME, CHECK_CLAUSE
                 FROM information_schema.CHECK_CONSTRAINTS
                 WHERE CONSTRAINT_SCHEMA NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')",
            )
            .await
            .unwrap_or_default()
        };
        for row in checks {
            let schema = text(&row, 0).unwrap_or_default();
            let table = text(&row, 1).unwrap_or_default();
            let clause = text(&row, 2).unwrap_or_default();
            if let Some(col_name) = parse_mariadb_json_check(&clause) {
                mariadb_json_cols.insert((schema, table, col_name));
            }
        }
    }

    let mut pk_positions: HashMap<(String, String, String), i16> = HashMap::new();
    let mut fks_by_table: HashMap<(String, String), BTreeMap<String, FkAccum>> = HashMap::new();
    for row in kcu_rows {
        let schema = text(&row, 0).unwrap_or_default();
        let table = text(&row, 1).unwrap_or_default();
        let constraint = text(&row, 2).unwrap_or_default();
        let col = text(&row, 3).unwrap_or_default();
        let ordinal: u64 = row.get(4).unwrap_or(1);
        let ref_schema = text(&row, 5);
        let ref_table = text(&row, 6);
        let ref_col = text(&row, 7);

        if constraint == "PRIMARY" {
            let pos = i16::try_from(ordinal).unwrap_or(i16::MAX);
            pk_positions.insert((schema, table, col), pos);
        } else if let (Some(to_db), Some(to_table), Some(to_col)) = (ref_schema, ref_table, ref_col)
        {
            let entry = fks_by_table
                .entry((schema, table))
                .or_default()
                .entry(constraint)
                .or_insert_with(|| FkAccum {
                    from_columns: Vec::new(),
                    to_database: to_db,
                    to_table,
                    to_columns: Vec::new(),
                });
            entry.from_columns.push(col);
            entry.to_columns.push(to_col);
        }
    }

    let mut cols_by_table: HashMap<(String, String), Vec<DiscoveredColumn>> = HashMap::new();
    let mut sizes: HashMap<(String, String), Vec<paging::Column>> = HashMap::new();
    for row in cols_rows {
        let schema = text(&row, 0).unwrap_or_default();
        let table = text(&row, 1).unwrap_or_default();
        let name = text(&row, 2).unwrap_or_default();
        let ordinal_raw: u64 = row.get(3).unwrap_or(1);
        let column_type = text(&row, 4).unwrap_or_default();
        let data_type = text(&row, 5).unwrap_or_default();
        let charset_name = text(&row, 6);
        let is_nullable = text(&row, 7).unwrap_or_default();
        let column_key = text(&row, 8).unwrap_or_default();
        let raw_comment = text(&row, 9);

        let pk_pos = pk_positions
            .get(&(schema.clone(), table.clone(), name.clone()))
            .copied();
        let is_primary_key = pk_pos.is_some() || column_key == "PRI";
        let comment = raw_comment.filter(|c| !c.is_empty());

        let is_mariadb_json = data_type.eq_ignore_ascii_case("longtext")
            && mariadb_json_cols.contains(&(schema.clone(), table.clone(), name.clone()));
        let canonical_type = if is_mariadb_json {
            data2dash_protocol::sources::CanonicalType::Json
        } else {
            map_discovered_canonical_type(&data_type, &column_type, charset_name.as_deref())
        };

        sizes
            .entry((schema.clone(), table.clone()))
            .or_default()
            .push(paging::Column {
                name: name.clone(),
                data_type: data_type.to_ascii_lowercase(),
                max_chars: row.get::<Option<u64>, usize>(10).flatten(),
                nullable: is_nullable.eq_ignore_ascii_case("YES"),
                scale: 0,
            });

        let column = DiscoveredColumn {
            name,
            ordinal_position: i32::try_from(ordinal_raw).unwrap_or(i32::MAX),
            canonical_type,
            data_type: if column_type.is_empty() {
                data_type
            } else {
                column_type
            },
            nullable: is_nullable.eq_ignore_ascii_case("YES"),
            is_primary_key,
            primary_key_position: pk_pos,
            // Set below, from all indexes of the table.
            is_indexed: false,
            comment,
        };
        cols_by_table
            .entry((schema, table))
            .or_default()
            .push(column);
    }

    let mut discovered_dbs = HashSet::new();
    let mut table_count = 0u64;
    let mut column_count = 0u64;

    for row in tables_rows {
        if ctx.cancel.is_cancelled() {
            return Err(ConnectorError::cancelled());
        }

        let db_name = text(&row, 0).unwrap_or_default();
        let table_name = text(&row, 1).unwrap_or_default();
        let table_type = text(&row, 2).unwrap_or_default();
        let row_est_raw: Option<u64> = row.get(3).flatten();
        let raw_comment = text(&row, 4);

        let kind_enum = if table_type.eq_ignore_ascii_case("VIEW") {
            TableKind::View
        } else {
            TableKind::Table
        };

        let comment = raw_comment.filter(|c| {
            !c.is_empty() && !(kind_enum == TableKind::View && c.eq_ignore_ascii_case("VIEW"))
        });

        let key = (db_name.clone(), table_name.clone());
        let mut columns = cols_by_table.remove(&key).unwrap_or_default();
        let parts = index_parts.remove(&key).unwrap_or_default();
        let typed = sizes.remove(&key).unwrap_or_default();
        let row_key = paging::row_key(&parts, &typed);
        let sortable = paging::sortable(&parts, &row_key, &typed, kind);
        for column in &mut columns {
            column.is_indexed = sortable.contains(&column.name);
        }
        let foreign_keys = fks_by_table
            .remove(&key)
            .map(|map| {
                map.into_iter()
                    .map(|(constraint_name, acc)| DiscoveredForeignKey {
                        constraint_name,
                        from_columns: acc.from_columns,
                        to_database: acc.to_database,
                        to_schema: String::new(),
                        to_table: acc.to_table,
                        to_columns: acc.to_columns,
                    })
                    .collect()
            })
            .unwrap_or_default();

        discovered_dbs.insert(db_name.clone());
        table_count += 1;
        column_count += columns.len() as u64;

        let table = DiscoveredTable {
            database_name: db_name,
            schema_name: String::new(),
            name: table_name,
            kind: kind_enum,
            row_estimate: row_est_raw.and_then(|v| i64::try_from(v).ok()),
            comment,
            columns,
            foreign_keys,
        };
        sink.push_table(table).await?;
    }

    let warnings: Vec<SourceWarning> =
        collect_warnings(conn, kind, db_filter, config.static_warnings()).await?;

    Ok(DiscoverSummary {
        schema_count: discovered_dbs.len() as u64,
        table_count,
        column_count,
        warnings,
    })
}

/// Reads a text column that may be NULL. `Row::get::<String>` panics on NULL.
fn text(row: &Row, index: usize) -> Option<String> {
    row.get::<Option<String>, _>(index).flatten()
}

fn parse_mariadb_json_check(clause: &str) -> Option<String> {
    let trimmed = clause.trim();
    let lower = trimmed.to_ascii_lowercase();
    let start = lower.find("json_valid(")? + "json_valid(".len();
    let rest = &trimmed[start..];
    let end = rest.find(')')?;
    let arg = rest[..end].trim();
    let unquoted = if arg.starts_with('`') && arg.ends_with('`') && arg.len() >= 2 {
        arg[1..arg.len() - 1].replace("``", "`")
    } else {
        arg.to_owned()
    };
    (!unquoted.is_empty()).then_some(unquoted)
}
