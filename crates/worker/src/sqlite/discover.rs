//! Read-only SQLite connection verification and catalog discovery.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    time::Duration,
};

use data2dash_protocol::{
    catalog::CatalogCheck,
    sources::{
        DiscoveredColumn, DiscoveredForeignKey, DiscoveredTable, SourceWarning, TableKind,
        WarningCode, WarningSeverity,
    },
    worker::{SqliteDiscovery, SqliteError, SqliteErrorKind, SqliteTestInfo},
};
use rusqlite::{Connection, OptionalExtension};

use super::{
    open::{OpenMode, inspect_and_open},
    sqlite_error,
    types::{ErrorStage, canonical_type, format_declared_type, map_sqlite_error, quote_ident},
};

pub fn test_connection(
    path: &Path,
    memory_bytes: u64,
    timeout: Duration,
) -> Result<SqliteTestInfo, SqliteError> {
    let opened = inspect_and_open(path, memory_bytes, timeout, OpenMode::Test)?;

    // Verify schema B-tree is readable.
    let mut stmt = opened
        .conn
        .prepare("SELECT count(*) FROM sqlite_schema")
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let _: i64 = stmt
        .query_row([], |row| row.get(0))
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    // For files up to 16 MiB, also run quick_check(1) to catch data-page corruption early.
    if opened.file_len <= 16 * 1024 * 1024 {
        let check: String = opened
            .conn
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        if !check.eq_ignore_ascii_case("ok") {
            return Err(sqlite_error(
                SqliteErrorKind::Damaged,
                "the SQLite file failed integrity check",
            ));
        }
    }

    Ok(SqliteTestInfo {
        sqlite_version: rusqlite::version().to_owned(),
        wal_without_sidecars: opened.wal_without_sidecars,
    })
}

pub fn discover(
    path: &Path,
    memory_bytes: u64,
    timeout: Duration,
) -> Result<SqliteDiscovery, SqliteError> {
    let opened = inspect_and_open(path, memory_bytes, timeout, OpenMode::Discover)?;
    let conn = &opened.conn;

    let mut table_entries = list_tables(conn)?;
    table_entries.sort_by(|a, b| a.name.cmp(&b.name));

    let row_estimates = load_row_estimates(conn)?;
    let mut warnings = Vec::new();
    let mut raw_tables: Vec<RawTable> = Vec::with_capacity(table_entries.len());
    let mut pk_by_table: HashMap<String, Vec<String>> = HashMap::new();

    for entry in table_entries {
        if entry.name.contains('\0') {
            return Err(sqlite_error(
                SqliteErrorKind::InvalidConfig,
                "table name contains a NUL character",
            ));
        }

        let Some(columns) = load_columns(conn, &entry, &mut warnings)? else {
            continue;
        };

        let mut pk_cols: Vec<(i64, String)> = columns
            .iter()
            .filter_map(|c| {
                c.primary_key_position
                    .map(|pos| (i64::from(pos), c.name.clone()))
            })
            .collect();
        pk_cols.sort_by_key(|(pos, _)| *pos);
        pk_by_table.insert(
            entry.name.clone(),
            pk_cols.into_iter().map(|(_, n)| n).collect(),
        );

        let indexed = if entry.table_type == "table" {
            load_indexed_columns(conn, &entry.name)?
        } else {
            HashSet::new()
        };

        let mut cols_with_idx = columns;
        for col in &mut cols_with_idx {
            if col.is_primary_key || indexed.contains(&col.name) {
                col.is_indexed = true;
            }
        }

        let raw_fks = if entry.table_type == "table" {
            load_raw_foreign_keys(conn, &entry.name)?
        } else {
            Vec::new()
        };

        let kind = if entry.table_type == "view" {
            TableKind::View
        } else {
            TableKind::Table
        };

        raw_tables.push(RawTable {
            name: entry.name.clone(),
            kind,
            row_estimate: row_estimates.get(&entry.name).copied(),
            columns: cols_with_idx,
            raw_fks,
        });
    }

    let mut check = CatalogCheck::default();
    let mut tables = Vec::with_capacity(raw_tables.len());

    for raw in raw_tables {
        let mut foreign_keys = Vec::with_capacity(raw.raw_fks.len());
        for fk in raw.raw_fks {
            let to_columns = resolve_fk_target_columns(&fk, &pk_by_table);
            let Some(to_columns) = to_columns else {
                continue;
            };
            if to_columns.len() != fk.from_columns.len() {
                continue;
            }
            foreign_keys.push(DiscoveredForeignKey {
                constraint_name: format!("fk_{}", fk.id),
                from_columns: fk.from_columns,
                to_database: String::new(),
                to_schema: String::new(),
                to_table: fk.to_table,
                to_columns,
            });
        }

        let table = DiscoveredTable {
            database_name: String::new(),
            schema_name: String::new(),
            name: raw.name,
            kind: raw.kind,
            row_estimate: raw.row_estimate,
            comment: None,
            columns: raw.columns,
            foreign_keys,
        };
        check.add(&table).map_err(|err| match err {
            data2dash_protocol::catalog::CatalogError::TooLarge => {
                sqlite_error(SqliteErrorKind::TooLarge, err.to_string())
            }
            data2dash_protocol::catalog::CatalogError::Invalid(_) => {
                sqlite_error(SqliteErrorKind::InvalidConfig, err.to_string())
            }
        })?;
        tables.push(table);
    }

    Ok(SqliteDiscovery {
        tables,
        warnings,
        wal_without_sidecars: opened.wal_without_sidecars,
    })
}

pub(crate) struct TableEntry {
    pub name: String,
    pub table_type: String,
    pub without_rowid: bool,
}

pub(crate) fn list_tables(conn: &Connection) -> Result<Vec<TableEntry>, SqliteError> {
    let mut stmt = conn
        .prepare("PRAGMA table_list")
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let rows = stmt
        .query_map([], |row| {
            let schema: Option<String> = row.get(0)?;
            let name: Option<String> = row.get(1)?;
            let table_type: Option<String> = row.get(2)?;
            let wr: i64 = row.get(4)?;
            Ok((schema, name, table_type, wr))
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut out = Vec::new();
    for item in rows {
        let (schema, name, table_type, wr) =
            item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        let Some(schema) = schema else { continue };
        let Some(name) = name else { continue };
        let Some(table_type) = table_type else {
            continue;
        };
        if schema != "main" || name.starts_with("sqlite_") {
            continue;
        }
        if matches!(table_type.as_str(), "table" | "view" | "virtual") {
            out.push(TableEntry {
                name,
                table_type,
                without_rowid: wr != 0,
            });
        }
    }
    Ok(out)
}

pub(crate) fn load_row_estimates(conn: &Connection) -> Result<HashMap<String, i64>, SqliteError> {
    let has_stat1: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sqlite_stat1'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    if has_stat1.is_none() {
        return Ok(HashMap::new());
    }

    let mut stmt = conn
        .prepare("SELECT tbl, stat FROM sqlite_stat1")
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let rows = stmt
        .query_map([], |row| {
            let tbl: Option<String> = row.get(0)?;
            let stat: Option<String> = row.get(1)?;
            Ok((tbl, stat))
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut estimates = HashMap::new();
    for item in rows {
        let (tbl, stat) = item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        if let (Some(tbl), Some(stat)) = (tbl, stat)
            && let Some(first) = stat.split_whitespace().next()
            && let Ok(n) = first.parse::<i64>()
            && n >= 0
        {
            estimates.entry(tbl).or_insert(n);
        }
    }
    Ok(estimates)
}

fn load_columns(
    conn: &Connection,
    entry: &TableEntry,
    warnings: &mut Vec<SourceWarning>,
) -> Result<Option<Vec<DiscoveredColumn>>, SqliteError> {
    let sql = format!("PRAGMA table_xinfo({})", quote_ident(&entry.name));
    let mut stmt = match conn.prepare(&sql) {
        Ok(stmt) => stmt,
        Err(err) => {
            if entry.table_type == "virtual" && is_missing_module_error(&err) {
                warnings.push(SourceWarning {
                    code: WarningCode::Custom("sqlite_virtual_table_skipped".to_owned()),
                    severity: WarningSeverity::Warning,
                    message_key: "connectors.sqlite.warnings.virtual_table_skipped".to_owned(),
                    details: Some(serde_json::json!({ "table": entry.name })),
                });
                return Ok(None);
            }
            return Err(map_sqlite_error(&err, ErrorStage::Prepare));
        }
    };

    let rows = stmt
        .query_map([], |row| {
            let cid: i64 = row.get(0)?;
            let name: Option<String> = row.get(1)?;
            let col_type: Option<String> = row.get(2)?;
            let notnull: i64 = row.get(3)?;
            let pk: i64 = row.get(5)?;
            let hidden: i64 = row.get(6)?;
            Ok((cid, name, col_type, notnull, pk, hidden))
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut columns = Vec::new();
    let mut seen_names = HashSet::new();
    let mut ordinal = 1i32;

    for item in rows {
        let (cid, name, col_type, notnull, pk, hidden) =
            item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        // hidden == 1 are internal hidden columns (e.g. FTS5 auxiliary hidden columns).
        // hidden == 0 (normal), 2 (virtual generated), 3 (stored generated) are user-visible.
        if hidden == 1 {
            continue;
        }
        let raw_name = name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("column_{}", cid.saturating_add(1)));
        let unique_name = deduplicate_name(&raw_name, &mut seen_names);
        let declared = col_type.as_deref();
        let data_type = format_declared_type(declared);
        let canonical = canonical_type(declared);
        let is_integer_pk =
            pk > 0 && declared.is_some_and(|d| d.trim().eq_ignore_ascii_case("INTEGER"));
        let nullable = notnull == 0 && !(pk > 0 && (entry.without_rowid || is_integer_pk));

        columns.push(DiscoveredColumn {
            name: unique_name,
            ordinal_position: ordinal,
            data_type,
            canonical_type: canonical,
            nullable,
            is_primary_key: pk > 0,
            primary_key_position: (pk > 0).then(|| i16::try_from(pk).unwrap_or(i16::MAX)),
            is_indexed: false,
            comment: None,
        });
        ordinal = ordinal.saturating_add(1);
    }

    Ok(Some(columns))
}

fn deduplicate_name(base: &str, seen: &mut HashSet<String>) -> String {
    if seen.insert(base.to_owned()) {
        return base.to_owned();
    }
    for suffix in 2u32.. {
        let candidate = format!("{base}_{suffix}");
        if seen.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

fn is_missing_module_error(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(_, Some(msg)) => {
            msg.contains("no such module") || msg.contains("vtab constructor failed")
        }
        _ => false,
    }
}

fn load_indexed_columns(
    conn: &Connection,
    table_name: &str,
) -> Result<HashSet<String>, SqliteError> {
    let list_sql = format!("PRAGMA index_list({})", quote_ident(table_name));
    let mut list_stmt = conn
        .prepare(&list_sql)
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let indexes = list_stmt
        .query_map([], |row| {
            let name: Option<String> = row.get(1)?;
            Ok(name)
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut index_names = Vec::new();
    for item in indexes {
        if let Some(name) = item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?
            && !name.is_empty()
        {
            index_names.push(name);
        }
    }

    let mut indexed = HashSet::new();
    for idx_name in index_names {
        let info_sql = format!("PRAGMA index_info({})", quote_ident(&idx_name));
        let Ok(mut info_stmt) = conn.prepare(&info_sql) else {
            continue;
        };
        let Ok(cols) = info_stmt.query_map([], |row| {
            let cid: i64 = row.get(1)?;
            let col_name: Option<String> = row.get(2)?;
            Ok((cid, col_name))
        }) else {
            continue;
        };
        for item in cols {
            let (cid, col_name) = item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
            // cid == -1 (rowid) and cid == -2 (expression) have no table column name.
            if cid >= 0
                && let Some(col) = col_name
                && !col.is_empty()
            {
                indexed.insert(col);
            }
        }
    }

    Ok(indexed)
}

struct RawForeignKey {
    id: i64,
    to_table: String,
    from_columns: Vec<String>,
    to_columns: Vec<Option<String>>,
}

struct RawTable {
    name: String,
    kind: TableKind,
    row_estimate: Option<i64>,
    columns: Vec<DiscoveredColumn>,
    raw_fks: Vec<RawForeignKey>,
}

fn load_raw_foreign_keys(
    conn: &Connection,
    table_name: &str,
) -> Result<Vec<RawForeignKey>, SqliteError> {
    let sql = format!("PRAGMA foreign_key_list({})", quote_ident(table_name));
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;

    let rows = stmt
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let seq: i64 = row.get(1)?;
            let to_table: Option<String> = row.get(2)?;
            let from_col: Option<String> = row.get(3)?;
            let to_col: Option<String> = row.get(4)?;
            Ok((id, seq, to_table, from_col, to_col))
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    #[allow(clippy::type_complexity)]
    let mut grouped: BTreeMap<i64, Vec<(i64, String, String, Option<String>)>> = BTreeMap::new();
    for item in rows {
        let (id, seq, to_table, from_col, to_col) =
            item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        let (Some(to_table), Some(from_col)) = (to_table, from_col) else {
            continue;
        };
        if to_table.is_empty() || from_col.is_empty() {
            continue;
        }
        grouped.entry(id).or_default().push((
            seq,
            to_table,
            from_col,
            to_col.filter(|c| !c.is_empty()),
        ));
    }

    let mut result = Vec::with_capacity(grouped.len());
    for (id, mut parts) in grouped {
        parts.sort_by_key(|(seq, _, _, _)| *seq);
        let to_table = parts[0].1.clone();
        let from_columns = parts.iter().map(|(_, _, f, _)| f.clone()).collect();
        let to_columns = parts.iter().map(|(_, _, _, t)| t.clone()).collect();
        result.push(RawForeignKey {
            id,
            to_table,
            from_columns,
            to_columns,
        });
    }
    Ok(result)
}

fn resolve_fk_target_columns(
    fk: &RawForeignKey,
    pk_by_table: &HashMap<String, Vec<String>>,
) -> Option<Vec<String>> {
    if fk.to_columns.iter().all(Option::is_some) {
        return Some(fk.to_columns.iter().filter_map(|c| c.clone()).collect());
    }
    // Omitted target column list in SQLite DDL means the primary key of `to_table`.
    pk_by_table.get(&fk.to_table).cloned()
}
