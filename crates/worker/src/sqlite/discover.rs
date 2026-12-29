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
use rusqlite::{Connection, ErrorCode, OptionalExtension, types::ValueRef};

use super::{
    open::{OpenMode, OpenedSqlite, with_opened},
    sqlite_error,
    types::{ErrorStage, canonical_type, format_declared_type, map_sqlite_error, quote_ident},
};

pub fn test_connection(
    path: &Path,
    expected_id: Option<(u64, u64)>,
    memory_bytes: u64,
    timeout: Duration,
) -> Result<SqliteTestInfo, SqliteError> {
    with_opened(
        path,
        expected_id,
        memory_bytes,
        timeout,
        OpenMode::Test,
        check_file,
    )
}

fn check_file(opened: &OpenedSqlite) -> Result<SqliteTestInfo, SqliteError> {
    // Verify schema B-tree is readable.
    let mut stmt = opened
        .conn
        .prepare("SELECT count(*) FROM sqlite_schema")
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let _: i64 = stmt
        .query_row([], |row| row.get(0))
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    // For files up to 16 MiB, also run quick_check(1) to catch data-page corruption early.
    if opened.file_len <= 16 * 1024 * 1024 && !quick_check(&opened.conn, "PRAGMA quick_check(1)")? {
        // One table is enough to stop the check of the whole file (rtree, or a part of the
        // application that wrote it). Check every other table alone, so that damage is found.
        let mut warnings = Vec::new();
        for entry in list_tables(&opened.conn, &mut warnings)? {
            if entry.table_type == "table" {
                let sql = format!("PRAGMA quick_check({})", quote_ident(&entry.name));
                quick_check(&opened.conn, &sql)?;
            }
        }
    }

    Ok(SqliteTestInfo {
        sqlite_version: rusqlite::version().to_owned(),
        wal_without_sidecars: opened.wal_without_sidecars,
    })
}

pub fn discover(
    path: &Path,
    expected_id: Option<(u64, u64)>,
    memory_bytes: u64,
    timeout: Duration,
) -> Result<SqliteDiscovery, SqliteError> {
    with_opened(
        path,
        expected_id,
        memory_bytes,
        timeout,
        OpenMode::Discover,
        read_catalog,
    )
}

fn read_catalog(opened: &OpenedSqlite) -> Result<SqliteDiscovery, SqliteError> {
    let conn = &opened.conn;
    // Only then can one of the tables need something that only its application has.
    let whole_check_compiles = conn.prepare("PRAGMA quick_check").is_ok();

    let mut warnings = Vec::new();
    let mut table_entries = list_tables(conn, &mut warnings)?;
    table_entries.sort_by(|a, b| a.name.cmp(&b.name));

    let row_estimates = load_row_estimates(conn)?;
    let mut raw_tables: Vec<RawTable> = Vec::with_capacity(table_entries.len());

    for entry in table_entries {
        if entry.name.contains('\0') {
            warnings.push(object_skipped_warning(
                &entry.name,
                entry.table_type == "virtual",
                "invalid_name",
            ));
            continue;
        }

        let columns = match load_columns(conn, &entry, &mut warnings) {
            Ok(Some(cols)) => cols,
            Ok(None) => continue,
            Err(err) if is_skippable_object_error(&err) && !opened.timed_out() => {
                warnings.push(object_skipped_warning(
                    &entry.name,
                    entry.table_type == "virtual",
                    &err.message,
                ));
                continue;
            }
            Err(err) => return Err(err),
        };

        let indexed = if entry.table_type == "table" {
            match load_indexed_columns(conn, &entry.name) {
                Ok(idx) => idx,
                Err(err) if is_skippable_object_error(&err) && !opened.timed_out() => {
                    warnings.push(object_skipped_warning(&entry.name, false, &err.message));
                    continue;
                }
                Err(err) => return Err(err),
            }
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
            match load_raw_foreign_keys(conn, &entry.name) {
                Ok(fks) => fks,
                Err(err) if is_skippable_object_error(&err) && !opened.timed_out() => {
                    warnings.push(object_skipped_warning(&entry.name, false, &err.message));
                    continue;
                }
                Err(err) => return Err(err),
            }
        } else {
            Vec::new()
        };

        if entry.table_type == "table"
            && let Some(reason) = missing_application_part(
                conn,
                &entry.name,
                cols_with_idx.len(),
                whole_check_compiles,
            )
        {
            warnings.push(needs_application_warning(&entry.name, &reason));
        }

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

    let mut targets_by_lower: HashMap<String, TableTarget> =
        HashMap::with_capacity(raw_tables.len());
    for raw in &raw_tables {
        let mut pk_cols: Vec<(i64, String)> = raw
            .columns
            .iter()
            .filter_map(|c| {
                c.primary_key_position
                    .map(|pos| (i64::from(pos), c.name.clone()))
            })
            .collect();
        pk_cols.sort_by_key(|(pos, _)| *pos);
        let cols_by_lower: HashMap<String, String> = raw
            .columns
            .iter()
            .map(|c| (c.name.to_ascii_lowercase(), c.name.clone()))
            .collect();
        targets_by_lower.insert(
            raw.name.to_ascii_lowercase(),
            TableTarget {
                real_name: raw.name.clone(),
                pk_cols: pk_cols.into_iter().map(|(_, n)| n).collect(),
                cols_by_lower,
            },
        );
    }

    let mut check = CatalogCheck::default();
    let mut tables = Vec::with_capacity(raw_tables.len());

    for raw in raw_tables {
        let from_cols_by_lower: HashMap<String, String> = raw
            .columns
            .iter()
            .map(|c| (c.name.to_ascii_lowercase(), c.name.clone()))
            .collect();
        let mut foreign_keys = Vec::with_capacity(raw.raw_fks.len());
        for fk in raw.raw_fks {
            let from_columns: Vec<String> = fk
                .from_columns
                .iter()
                .map(|c| {
                    from_cols_by_lower
                        .get(&c.to_ascii_lowercase())
                        .cloned()
                        .unwrap_or_else(|| c.clone())
                })
                .collect();

            let Some((to_table, to_columns)) =
                resolve_fk_target(&fk, &from_columns, &targets_by_lower)
            else {
                warnings.push(unresolved_fk_warning(&raw.name, &fk.to_table));
                continue;
            };

            foreign_keys.push(DiscoveredForeignKey {
                constraint_name: format!("fk_{}", fk.id),
                from_columns,
                to_database: String::new(),
                to_schema: String::new(),
                to_table,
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

/// Runs one `quick_check`. `false` means that SQLite cannot check this at all, which says
/// nothing about damage.
fn quick_check(conn: &Connection, sql: &str) -> Result<bool, SqliteError> {
    match conn.query_row(sql, [], |row| row.get::<_, String>(0)) {
        Ok(check) if check.eq_ignore_ascii_case("ok") => Ok(true),
        Ok(_) => Err(sqlite_error(
            SqliteErrorKind::Damaged,
            "the SQLite file failed integrity check",
        )),
        Err(err) if is_uncheckable_error(&err) => Ok(false),
        Err(err) => Err(map_sqlite_error(&err, ErrorStage::Step)),
    }
}

fn is_uncheckable_error(err: &rusqlite::Error) -> bool {
    let denied = matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::AuthorizationForStatementDenied)
    );
    let message = err.to_string();
    denied
        || missing_application_message(&message).is_some()
        || [
            "no such module",
            "vtab constructor failed",
            "not authorized",
            "no such table",
            "unsafe use of",
        ]
        .iter()
        .any(|part| message.contains(part))
}

/// What SQLite says about a collation or function that only the application of the file has.
fn missing_application_message(message: &str) -> Option<&str> {
    [
        "no such collation sequence",
        "no such function",
        "unknown function",
    ]
    .iter()
    .find_map(|part| message.find(part).map(|start| &message[start..]))
}

/// Why a table cannot be fully read, sorted or checked without the application that wrote it.
/// The statements are only compiled, never run.
fn missing_application_part(
    conn: &Connection,
    table: &str,
    columns: usize,
    whole_check_compiles: bool,
) -> Option<String> {
    let order: Vec<String> = (1..=columns).map(|column| column.to_string()).collect();
    let mut statements = vec![format!(
        "SELECT * FROM {} ORDER BY {}",
        quote_ident(table),
        order.join(", ")
    )];
    if !whole_check_compiles {
        statements.push(format!("PRAGMA quick_check({})", quote_ident(table)));
    }
    statements.iter().find_map(|sql| {
        let message = conn.prepare(sql).err()?.to_string();
        missing_application_message(&message)
            .map(|found| found.chars().take(128).collect::<String>())
    })
}

fn needs_application_warning(table: &str, reason: &str) -> SourceWarning {
    SourceWarning {
        code: WarningCode::Custom("sqlite_needs_application".to_owned()),
        severity: WarningSeverity::Warning,
        message_key: "connectors.sqlite.warnings.needs_application".to_owned(),
        details: Some(serde_json::json!({ "table": table, "reason": reason })),
    }
}

fn is_skippable_object_error(err: &SqliteError) -> bool {
    matches!(
        err.kind,
        SqliteErrorKind::SyntaxError
            | SqliteErrorKind::ReadOnlyViolation
            | SqliteErrorKind::InvalidConfig
    )
}

fn object_skipped_warning(name: &str, is_virtual: bool, reason: &str) -> SourceWarning {
    if is_virtual {
        SourceWarning {
            code: WarningCode::Custom("sqlite_virtual_table_skipped".to_owned()),
            severity: WarningSeverity::Warning,
            message_key: "connectors.sqlite.warnings.virtual_table_skipped".to_owned(),
            details: Some(serde_json::json!({ "table": name, "reason": reason })),
        }
    } else {
        SourceWarning {
            code: WarningCode::Custom("sqlite_object_skipped".to_owned()),
            severity: WarningSeverity::Warning,
            message_key: "connectors.sqlite.warnings.object_skipped".to_owned(),
            details: Some(serde_json::json!({ "object": name, "reason": reason })),
        }
    }
}

fn unresolved_fk_warning(table: &str, to_table: &str) -> SourceWarning {
    SourceWarning {
        code: WarningCode::Custom("sqlite_unresolved_foreign_key".to_owned()),
        severity: WarningSeverity::Warning,
        message_key: "connectors.sqlite.warnings.unresolved_foreign_key".to_owned(),
        details: Some(serde_json::json!({ "table": table, "to_table": to_table })),
    }
}

pub(crate) struct TableEntry {
    pub name: String,
    pub table_type: String,
    pub without_rowid: bool,
}

pub(crate) fn list_tables(
    conn: &Connection,
    warnings: &mut Vec<SourceWarning>,
) -> Result<Vec<TableEntry>, SqliteError> {
    let mut stmt = conn
        .prepare("PRAGMA table_list")
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?
    {
        let Some(schema) = read_utf8_text(
            row.get_ref(0)
                .map_err(|e| map_sqlite_error(&e, ErrorStage::Step))?,
        ) else {
            continue;
        };
        let name_ref = row
            .get_ref(1)
            .map_err(|e| map_sqlite_error(&e, ErrorStage::Step))?;
        let Some(table_type) = read_utf8_text(
            row.get_ref(2)
                .map_err(|e| map_sqlite_error(&e, ErrorStage::Step))?,
        ) else {
            continue;
        };
        let wr: i64 = row
            .get(4)
            .map_err(|e| map_sqlite_error(&e, ErrorStage::Step))?;

        if schema != "main" || !matches!(table_type.as_str(), "table" | "view" | "virtual") {
            continue;
        }
        let name = match name_ref {
            ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                Ok(s) => s.to_owned(),
                Err(_) => {
                    warnings.push(object_skipped_warning(
                        &String::from_utf8_lossy(bytes),
                        table_type == "virtual",
                        "invalid UTF-8 object name",
                    ));
                    continue;
                }
            },
            _ => continue,
        };
        if name.starts_with("sqlite_") {
            continue;
        }
        out.push(TableEntry {
            name,
            table_type,
            without_rowid: wr != 0,
        });
    }
    Ok(out)
}

fn read_utf8_text(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(ToOwned::to_owned),
        _ => None,
    }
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
    let mut rows = stmt
        .query([])
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut estimates: HashMap<String, i64> = HashMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?
    {
        let Some(tbl) = read_utf8_text(
            row.get_ref(0)
                .map_err(|e| map_sqlite_error(&e, ErrorStage::Step))?,
        ) else {
            continue;
        };
        let Some(stat) = read_utf8_text(
            row.get_ref(1)
                .map_err(|e| map_sqlite_error(&e, ErrorStage::Step))?,
        ) else {
            continue;
        };
        if let Some(first) = stat.split_whitespace().next()
            && let Ok(n) = first.parse::<i64>()
            && n >= 0
        {
            // A table with partial indexes has multiple rows in sqlite_stat1; the largest first
            // number belongs to the full table/full index rather than a filtered partial index.
            estimates
                .entry(tbl)
                .and_modify(|cur| *cur = (*cur).max(n))
                .or_insert(n);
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

struct TableTarget {
    real_name: String,
    pk_cols: Vec<String>,
    cols_by_lower: HashMap<String, String>,
}

fn resolve_fk_target(
    fk: &RawForeignKey,
    from_columns: &[String],
    targets_by_lower: &HashMap<String, TableTarget>,
) -> Option<(String, Vec<String>)> {
    if let Some(target) = targets_by_lower.get(&fk.to_table.to_ascii_lowercase()) {
        let to_columns = if fk.to_columns.iter().all(Option::is_some) {
            let mut resolved = Vec::with_capacity(fk.to_columns.len());
            for col in fk.to_columns.iter().flatten() {
                let real_col = target.cols_by_lower.get(&col.to_ascii_lowercase())?.clone();
                resolved.push(real_col);
            }
            resolved
        } else {
            // Omitted target column list in SQLite DDL means the primary key of `to_table`.
            if target.pk_cols.is_empty() {
                return None;
            }
            target.pk_cols.clone()
        };
        if to_columns.len() != from_columns.len() {
            return None;
        }
        return Some((target.real_name.clone(), to_columns));
    }

    // Target table is absent from schema (dropped or skipped): keep explicit column FKs as
    // catalog metadata, and skip + warn when target columns were omitted.
    if fk.to_columns.iter().all(Option::is_some) && fk.to_columns.len() == from_columns.len() {
        let to_columns = fk.to_columns.iter().filter_map(|c| c.clone()).collect();
        return Some((fk.to_table.clone(), to_columns));
    }
    None
}
