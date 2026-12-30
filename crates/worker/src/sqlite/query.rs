//! Read-only preview pagination and bounded query execution for SQLite.

use std::{collections::HashSet, io::Write, path::Path, time::Duration};

use base64::{display::Base64Display, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    keyset::{OrderTerm, decode_marker, encode_marker},
    preview::SOURCE_VALUE_BYTES,
    worker::{
        ColumnInfo, MAX_STREAM_LINE_BYTES, Param, SqliteError, SqliteErrorKind, StreamEnd,
        StreamHeader, StreamMarker,
    },
};
use rusqlite::{
    Connection, Statement, params_from_iter,
    types::{Value, ValueRef},
};
use serde::{Serialize, Serializer, ser::SerializeSeq};

use super::{
    discover::{list_tables, load_row_estimates},
    open::{OpenMode, with_opened},
    paging::{key_value, marker_holds, ranges_after, sortable_columns},
    sqlite_error,
    types::{
        ErrorStage, canonical_type, format_declared_type, map_sqlite_error, map_sqlite_query_error,
        param_to_sqlite, quote_ident,
    },
};
use crate::stream::{BoundedLineWriter, RowWriteError, write_control_line};

#[allow(clippy::too_many_arguments)]
pub fn stream_page(
    path: &Path,
    expected_id: Option<(u64, u64)>,
    table_name: &str,
    offset: u64,
    limit: u32,
    sort: &[(String, bool)],
    by_index: bool,
    after: Option<&str>,
    memory_bytes: u64,
    timeout: Duration,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let outcome = with_opened(
        path,
        expected_id,
        memory_bytes,
        timeout,
        OpenMode::Discover,
        |opened| {
            stream_page_inner(
                &opened.conn,
                table_name,
                offset,
                limit,
                sort,
                by_index,
                after,
                out,
            )
        },
    );
    match outcome {
        Ok(Ok(())) => write_control_line(out, &StreamEnd::Ok {}),
        Ok(Err(io_err)) => Err(io_err),
        Err(error) => write_control_line(out, &StreamEnd::SqliteError { error }),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stream_page_inner(
    conn: &Connection,
    table_name: &str,
    offset: u64,
    limit: u32,
    sort: &[(String, bool)],
    by_index: bool,
    after: Option<&str>,
    out: &mut dyn Write,
) -> Result<std::io::Result<()>, SqliteError> {
    let mut table_warnings = Vec::new();
    let tables = list_tables(conn, &mut table_warnings)?;
    let Some(entry) = tables.into_iter().find(|t| t.name == table_name) else {
        return Err(sqlite_error(
            SqliteErrorKind::TableNotFound,
            "the requested table was not found",
        ));
    };

    let row_estimates = load_row_estimates(conn)?;
    let row_estimate = row_estimates
        .get(&entry.name)
        .and_then(|&v| u64::try_from(v).ok());

    let col_info = load_preview_columns(conn, &entry.name)?;
    if col_info.is_empty() {
        return Err(sqlite_error(
            SqliteErrorKind::TableNotFound,
            "the requested table has no selectable columns",
        ));
    }

    let mut sort_sql_cols = Vec::with_capacity(sort.len());
    for (col, desc) in sort {
        let Some(found) = col_info
            .iter()
            .find(|c| c.name == *col || c.sql_name == *col)
        else {
            return Err(sqlite_error(
                SqliteErrorKind::InvalidConfig,
                "preview sort references an unknown column",
            ));
        };
        sort_sql_cols.push((found.sql_name.clone(), *desc));
    }

    if by_index && !sort_sql_cols.is_empty() {
        let sortable = sortable_columns(conn, &entry.name, &entry.table_type, entry.without_rowid)?;
        if sort_sql_cols.len() > 1 || !sortable.contains(&sort_sql_cols[0].0) {
            return Err(sqlite_error(
                SqliteErrorKind::SortNotAllowed,
                "no index gives this order",
            ));
        }
    }

    let tiebreak = find_tiebreakers(
        conn,
        &entry.name,
        &entry.table_type,
        entry.without_rowid,
        &col_info,
    )?;

    let rowid_alias = (entry.table_type == "table" && !entry.without_rowid)
        .then(|| rowid_column(&col_info))
        .flatten();
    let expression = |sql_name: &str| format!("_t.{}", quote_ident(sql_name));
    let mut order: Vec<OrderTerm> = sort_sql_cols
        .iter()
        .map(|(sql_col, desc)| OrderTerm {
            column: sql_col.clone(),
            descending: *desc,
            nullable: rowid_alias != Some(sql_col.as_str())
                && !col_info.iter().any(|c| c.sql_name == *sql_col && c.notnull),
        })
        .collect();
    let mut expressions: Vec<String> = order.iter().map(|t| expression(&t.column)).collect();
    // Ties go the way of the sort, as the end of an index does.
    let descending = order.first().is_some_and(|term| term.descending);
    let mut order_parts: Vec<String> = order
        .iter()
        .zip(&expressions)
        .map(|(term, expr)| format!("{expr} {}", direction(term.descending)))
        .collect();

    let keyed = match tiebreak {
        Tiebreak::Rowid(alias) => {
            // A sort by the rowid itself tells all rows apart.
            let by_rowid =
                rowid_alias.is_some_and(|name| order.first().is_some_and(|t| t.column == name));
            if !by_rowid {
                order.push(OrderTerm {
                    column: alias.to_owned(),
                    descending,
                    nullable: false,
                });
                expressions.push(format!("_t.{alias}"));
                order_parts.push(format!("_t.{alias} {}", direction(descending)));
            }
            true
        }
        Tiebreak::Key(columns) => {
            for column in columns {
                if order.iter().any(|term| term.column == column) {
                    continue;
                }
                let expr = expression(&column);
                order_parts.push(format!("{expr} {}", direction(descending)));
                expressions.push(expr);
                order.push(OrderTerm {
                    column,
                    descending,
                    nullable: false,
                });
            }
            true
        }
        Tiebreak::Digest(parts) => {
            order_parts.extend(parts);
            false
        }
    };

    let offset_i64 = i64::try_from(offset).map_err(|_| {
        sqlite_error(
            SqliteErrorKind::InvalidConfig,
            "preview offset out of range",
        )
    })?;
    // A table with a key is paged by its marker alone.
    if keyed && offset > 0 {
        return Err(sqlite_error(
            SqliteErrorKind::InvalidConfig,
            "invalid page cursor",
        ));
    }

    // A page after a marker is read range by range.
    let ranges = match after {
        None => vec![(String::new(), Vec::new())],
        Some(token) => keyed
            .then(|| decode_marker(token, &order))
            .flatten()
            .and_then(|values| {
                let fits = order
                    .iter()
                    .zip(&values)
                    .all(|(term, value)| marker_holds(&col_info, rowid_alias, &term.column, value));
                fits.then(|| ranges_after(&expressions, &order, &values))?
            })
            .ok_or_else(|| sqlite_error(SqliteErrorKind::InvalidConfig, "invalid page cursor"))?,
    };

    let order_clause = if order_parts.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", order_parts.join(", "))
    };

    // A long value is read only far enough to see that its cell has to be cut.
    let mut select_exprs: Vec<String> = col_info
        .iter()
        .map(|col| {
            let q = quote_ident(&col.sql_name);
            format!(
                "CASE \
                 WHEN typeof(_t.{q}) = 'blob' AND length(_t.{q}) > {SOURCE_VALUE_BYTES} \
                 THEN substr(_t.{q}, 1, {SOURCE_VALUE_BYTES}) \
                 WHEN typeof(_t.{q}) = 'text' AND octet_length(_t.{q}) > {SOURCE_VALUE_BYTES} \
                 THEN CAST(substr(CAST(_t.{q} AS BLOB), 1, {SOURCE_VALUE_BYTES}) AS TEXT) \
                 ELSE _t.{q} \
                 END"
            )
        })
        .collect();
    let width = col_info.len();
    if keyed {
        select_exprs.extend(expressions.iter().cloned());
    }

    let columns: Vec<ColumnInfo> = col_info
        .iter()
        .map(|c| ColumnInfo {
            name: c.name.clone(),
            data_type: c.data_type.clone(),
            canonical_type: c.canonical_type,
        })
        .collect();
    if let Err(io_err) = write_control_line(
        out,
        &StreamHeader {
            columns,
            row_estimate,
        },
    ) {
        return Ok(Err(io_err));
    }

    let marker_order = keyed.then_some(order.as_slice());
    let mut left = u64::from(limit);
    for (where_clause, key_params) in ranges {
        if left == 0 {
            break;
        }
        let sql = format!(
            "SELECT {} FROM {} AS _t{where_clause}{order_clause} LIMIT ?1 OFFSET ?2",
            select_exprs.join(", "),
            quote_ident(&entry.name)
        );
        let mut params = vec![
            Value::Integer(i64::try_from(left).unwrap_or(i64::MAX)),
            Value::Integer(offset_i64),
        ];
        params.extend(key_params);

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
        let rows_cursor = stmt
            .query(params_from_iter(params))
            .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        match stream_cursor_rows(rows_cursor, width, marker_order, out)? {
            Ok(written) => left = left.saturating_sub(written),
            Err(io_err) => return Ok(Err(io_err)),
        }
    }

    Ok(Ok(()))
}

fn direction(descending: bool) -> &'static str {
    if descending { "DESC" } else { "ASC" }
}

pub fn stream_query(
    path: &Path,
    expected_id: Option<(u64, u64)>,
    sql: &str,
    params: &[Param],
    memory_bytes: u64,
    timeout: Duration,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let outcome = with_opened(
        path,
        expected_id,
        memory_bytes,
        timeout,
        OpenMode::Query,
        |opened| stream_rows_inner(&opened.conn, sql, params, out),
    );
    match outcome {
        Ok(Ok(())) => write_control_line(out, &StreamEnd::Ok {}),
        Ok(Err(io_err)) => Err(io_err),
        Err(error) => write_control_line(out, &StreamEnd::SqliteError { error }),
    }
}

fn stream_rows_inner(
    conn: &Connection,
    sql: &str,
    params: &[Param],
    out: &mut dyn Write,
) -> Result<std::io::Result<()>, SqliteError> {
    let mut stmt = conn
        .prepare(sql)
        .map_err(|err| map_sqlite_query_error(&err, ErrorStage::Prepare, sql))?;

    if stmt.parameter_count() != params.len() {
        return Err(sqlite_error(
            SqliteErrorKind::InvalidConfig,
            format!(
                "expected {} query parameters, got {}",
                stmt.parameter_count(),
                params.len()
            ),
        ));
    }

    let sqlite_params: Vec<_> = params
        .iter()
        .map(param_to_sqlite)
        .collect::<Result<Vec<_>, _>>()?;

    let columns = columns_from_stmt(&stmt);
    let width = columns.len();
    if let Err(io_err) = write_control_line(
        out,
        &StreamHeader {
            columns,
            row_estimate: None,
        },
    ) {
        return Ok(Err(io_err));
    }

    let rows_cursor = stmt
        .query(params_from_iter(sqlite_params))
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
    Ok(stream_cursor_rows(rows_cursor, width, None, out)?.map(|_| ()))
}

/// Writes the rows and returns how many. With `order`, the columns after the first `width` hold the
/// key of each row, and a line with its marker goes before the row.
fn stream_cursor_rows(
    mut rows_cursor: rusqlite::Rows<'_>,
    width: usize,
    order: Option<&[OrderTerm]>,
    out: &mut dyn Write,
) -> Result<std::io::Result<u64>, SqliteError> {
    let mut line_writer = BoundedLineWriter::new();
    let mut written = 0;
    while let Some(row) = rows_cursor
        .next()
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?
    {
        // Pre-check uncompressed text/blob sizes before serializing so wide views of shared
        // blobs (e.g. 16 MB * 1,000 columns) stop immediately without allocating gigabytes.
        let mut raw_est = 2usize;
        for index in 0..width {
            let value = row
                .get_ref(index)
                .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
            let cell_est = match value {
                ValueRef::Text(text) => text.len().saturating_add(3),
                ValueRef::Blob(blob) => (blob.len().div_ceil(3) * 4).saturating_add(10),
                _ => 2,
            };
            raw_est = raw_est.saturating_add(cell_est);
            if raw_est >= MAX_STREAM_LINE_BYTES {
                return Err(sqlite_error(
                    SqliteErrorKind::RowTooLarge,
                    "a single row exceeded the size limit",
                ));
            }
        }

        if let Some(order) = order {
            let values = (width..width + order.len())
                .map(|index| row.get_ref(index).map(key_value))
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
            let line = StreamMarker {
                marker: encode_marker(order, values),
            };
            if let Err(io_err) = write_control_line(out, &line) {
                return Ok(Err(io_err));
            }
        }

        let serializer = SqliteRowLine { row, width };
        match line_writer.write_row(out, &serializer) {
            Ok(()) => {}
            Err(RowWriteError::RowTooLarge) => {
                return Err(sqlite_error(
                    SqliteErrorKind::RowTooLarge,
                    "a single row exceeded the size limit",
                ));
            }
            Err(RowWriteError::Unsupported(msg)) => {
                return Err(sqlite_error(SqliteErrorKind::ValueError, msg));
            }
            Err(RowWriteError::Io(io_err)) => return Ok(Err(io_err)),
        }
        written += 1;
    }

    Ok(Ok(written))
}

struct SqliteRowLine<'a> {
    row: &'a rusqlite::Row<'a>,
    width: usize,
}

impl Serialize for SqliteRowLine<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        struct Base64Cell<'a>(&'a [u8]);
        impl Serialize for Base64Cell<'_> {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(&Base64Display::new(self.0, &BASE64_STANDARD))
            }
        }

        struct IntStringCell(i64);
        impl Serialize for IntStringCell {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(&self.0)
            }
        }

        let mut seq = serializer.serialize_seq(Some(self.width))?;
        for index in 0..self.width {
            let value = self
                .row
                .get_ref(index)
                .map_err(|e| serde::ser::Error::custom(e.to_string()))?;
            match value {
                ValueRef::Null => seq.serialize_element(&Option::<()>::None)?,
                ValueRef::Integer(n) => seq.serialize_element(&IntStringCell(n))?,
                ValueRef::Real(f) => {
                    if f.is_nan() {
                        seq.serialize_element("NaN")?;
                    } else if f == f64::INFINITY {
                        seq.serialize_element("Infinity")?;
                    } else if f == f64::NEG_INFINITY {
                        seq.serialize_element("-Infinity")?;
                    } else {
                        let normalized = if f == 0.0 { 0.0 } else { f };
                        seq.serialize_element(&normalized)?;
                    }
                }
                ValueRef::Text(bytes) => {
                    let text = String::from_utf8_lossy(bytes);
                    seq.serialize_element(&*text)?;
                }
                ValueRef::Blob(bytes) => seq.serialize_element(&Base64Cell(bytes))?,
            }
        }
        seq.end()
    }
}

fn columns_from_stmt(stmt: &Statement<'_>) -> Vec<ColumnInfo> {
    stmt.columns()
        .map(|col| {
            let decl = col.decl_type();
            ColumnInfo {
                name: col.name().to_owned(),
                data_type: format_declared_type(decl),
                canonical_type: canonical_type(decl),
            }
        })
        .collect()
}

pub(super) struct PreviewCol {
    pub(super) sql_name: String,
    name: String,
    pub(super) data_type: String,
    canonical_type: data2dash_protocol::sources::CanonicalType,
    notnull: bool,
    pub(super) pk_pos: i64,
}

pub(super) fn load_preview_columns(
    conn: &Connection,
    table_name: &str,
) -> Result<Vec<PreviewCol>, SqliteError> {
    let sql = format!("PRAGMA table_xinfo({})", quote_ident(table_name));
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let rows = stmt
        .query_map([], |row| {
            let cid: i64 = row.get(0)?;
            let name: Option<String> = row.get(1)?;
            let decl: Option<String> = row.get(2)?;
            let notnull: i64 = row.get(3)?;
            let pk: i64 = row.get(5)?;
            let hidden: i64 = row.get(6)?;
            Ok((cid, name, decl, notnull, pk, hidden))
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut cols = Vec::new();
    let mut seen_names = HashSet::new();
    for item in rows {
        let (cid, raw_name, decl, notnull, pk, hidden) =
            item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        if hidden == 1 {
            continue;
        }
        let sql_name = raw_name.unwrap_or_default();
        let base_name = if sql_name.is_empty() {
            format!("column_{}", cid.saturating_add(1))
        } else {
            sql_name.clone()
        };
        let mut name = base_name.clone();
        if !seen_names.insert(name.clone()) {
            for suffix in 2u32.. {
                let candidate = format!("{base_name}_{suffix}");
                if seen_names.insert(candidate.clone()) {
                    name = candidate;
                    break;
                }
            }
        }
        let declared = decl.as_deref();
        cols.push(PreviewCol {
            sql_name,
            name,
            data_type: format_declared_type(declared),
            canonical_type: canonical_type(declared),
            notnull: notnull != 0,
            pk_pos: pk,
        });
    }
    Ok(cols)
}

/// What orders the rows that the chosen sort leaves equal.
pub(super) enum Tiebreak {
    /// Columns that tell all rows apart, so that a page can go on after the row before it.
    Rowid(&'static str),
    Key(Vec<String>),
    /// Nothing tells rows apart. Pages go by offset.
    Digest(Vec<String>),
}

/// The column that is the rowid under another name: the only key column, of type `INTEGER`.
fn rowid_column(columns: &[PreviewCol]) -> Option<&str> {
    let mut keys = columns.iter().filter(|c| c.pk_pos > 0);
    let key = keys.next()?;
    (keys.next().is_none() && key.data_type.eq_ignore_ascii_case("INTEGER"))
        .then_some(key.sql_name.as_str())
}

pub(super) fn find_tiebreakers(
    conn: &Connection,
    table_name: &str,
    table_type: &str,
    without_rowid: bool,
    columns: &[PreviewCol],
) -> Result<Tiebreak, SqliteError> {
    // 1. Standard rowid table: an unshadowed rowid alias is guaranteed unique and non-null.
    if table_type == "table" && !without_rowid {
        let col_lower: HashSet<String> = columns
            .iter()
            .map(|c| c.sql_name.to_ascii_lowercase())
            .collect();
        for alias in ["_rowid_", "rowid", "oid"] {
            if !col_lower.contains(alias) {
                return Ok(Tiebreak::Rowid(alias));
            }
        }
    }

    // 2. WITHOUT ROWID or shadowed rowid: primary key or a non-partial unique index with non-null columns.
    if table_type == "table" {
        let mut pk_cols: Vec<(i64, &PreviewCol)> = columns
            .iter()
            .filter(|c| c.pk_pos > 0)
            .map(|c| (c.pk_pos, c))
            .collect();
        pk_cols.sort_by_key(|(pos, _)| *pos);
        if !pk_cols.is_empty() && (without_rowid || pk_cols.iter().all(|(_, c)| c.notnull)) {
            return Ok(Tiebreak::Key(
                pk_cols
                    .into_iter()
                    .map(|(_, c)| c.sql_name.clone())
                    .collect(),
            ));
        }

        if let Some(unique_cols) = find_unique_non_null_index(conn, table_name, columns)? {
            return Ok(Tiebreak::Key(unique_cols));
        }
    }

    // 3. Views, virtual tables, or tables without a unique non-null key:
    // Use one deterministic expression digest across all columns (including the sorted column so
    // collation ties like NOCASE or mixed int/real values are broken) without hitting the
    // ORDER BY term limit on wide tables/views.
    Ok(Tiebreak::Digest(single_row_digest_tiebreaker(columns)))
}

fn single_row_digest_tiebreaker(columns: &[PreviewCol]) -> Vec<String> {
    let per_col: Vec<String> = columns
        .iter()
        .map(|col| {
            let q = quote_ident(&col.sql_name);
            format!(
                "CASE \
                 WHEN typeof(_t.{q}) IN ('blob', 'text') AND octet_length(_t.{q}) > 1024 \
                 THEN typeof(_t.{q}) || ':' || octet_length(_t.{q}) || ':' || hex(substr(_t.{q}, 1, 128)) \
                 ELSE quote(_t.{q}) \
                 END"
            )
        })
        .collect();
    if per_col.is_empty() {
        return Vec::new();
    }
    if per_col.len() == 1 {
        return vec![format!("{} ASC", per_col[0])];
    }

    const CHUNK: usize = 64;
    let chunks: Vec<String> = per_col
        .chunks(CHUNK)
        .map(|group| format!("concat_ws('|', {})", group.join(", ")))
        .collect();
    let digest = if chunks.len() == 1 {
        chunks.into_iter().next().unwrap_or_default()
    } else {
        format!("concat_ws('|', {})", chunks.join(", "))
    };
    vec![format!("{digest} ASC")]
}

fn find_unique_non_null_index(
    conn: &Connection,
    table_name: &str,
    columns: &[PreviewCol],
) -> Result<Option<Vec<String>>, SqliteError> {
    let notnull_cols: HashSet<&str> = columns
        .iter()
        .filter(|c| c.notnull)
        .map(|c| c.sql_name.as_str())
        .collect();

    let list_sql = format!("PRAGMA index_list({})", quote_ident(table_name));
    let mut list_stmt = conn
        .prepare(&list_sql)
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Prepare))?;
    let indexes = list_stmt
        .query_map([], |row| {
            let name: Option<String> = row.get(1)?;
            let unique: i64 = row.get(2)?;
            let partial: i64 = row.get(4)?;
            Ok((name, unique, partial))
        })
        .map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;

    let mut candidates = Vec::new();
    for item in indexes {
        let (name, unique, partial) =
            item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
        if unique != 0
            && partial == 0
            && let Some(name) = name
            && !name.is_empty()
        {
            candidates.push(name);
        }
    }

    for idx_name in candidates {
        let info_sql = format!("PRAGMA index_info({})", quote_ident(&idx_name));
        let Ok(mut info_stmt) = conn.prepare(&info_sql) else {
            continue;
        };
        let Ok(rows) = info_stmt.query_map([], |row| {
            let seqno: i64 = row.get(0)?;
            let cid: i64 = row.get(1)?;
            let name: Option<String> = row.get(2)?;
            Ok((seqno, cid, name))
        }) else {
            continue;
        };

        let mut parts = Vec::new();
        let mut valid = true;
        for item in rows {
            let (seqno, cid, name) =
                item.map_err(|err| map_sqlite_error(&err, ErrorStage::Step))?;
            if cid < 0 {
                valid = false;
                break;
            }
            let Some(col_name) = name.filter(|n| notnull_cols.contains(n.as_str())) else {
                valid = false;
                break;
            };
            parts.push((seqno, col_name));
        }
        if valid && !parts.is_empty() {
            parts.sort_by_key(|(seqno, _)| *seqno);
            return Ok(Some(parts.into_iter().map(|(_, n)| n).collect()));
        }
    }

    Ok(None)
}
