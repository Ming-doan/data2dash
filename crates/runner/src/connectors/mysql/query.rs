use std::{collections::HashSet, time::Instant};

use data2dash_protocol::sources::{ConnectorErrorCode, ErrorPosition};
use data2dash_sqlguard::{Dialect, ErrorCode as GuardErrorCode, GuardError};
use futures_util::TryStreamExt;
use mysql_async::{Conn, Opts, Params, Row, Value, prelude::Queryable};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{
    config::MysqlConfig,
    paging::{self, Keyset},
    session::{ServerKind, SessionInfo, map_driver_error, run_with_cancel},
    types::{cell_from_mysql, estimate_cell_bytes, param_to_mysql, result_column_from_mysql},
};
use crate::connectors::{
    CellValue, ConnectorError, MAX_PREVIEW_OFFSET, PageCursor, PreviewPage, PreviewRequest,
    QueryChunk, QueryRequest, QuerySummary, SortDirection, SortSpec, TruncationReason,
    sort_not_allowed,
};

/// Name, key, type, length, whether NULL may be in it, and digits after the point of a column.
type ColumnRow = (String, String, String, Option<u64>, String, Option<u32>);

const STREAM_BATCH_SIZE: usize = 64;
/// The server compares only the first `max_sort_length` bytes of a text, 1024 by default.
const MAX_FULLY_SORTED_CHARS: u64 = 255;

pub async fn execute_preview(
    conn: &mut Conn,
    config: &MysqlConfig,
    req: &PreviewRequest,
    by_index: bool,
    info: &SessionInfo,
    cancel: &CancellationToken,
    kill_opts: Opts,
) -> Result<PreviewPage, ConnectorError> {
    let offset = match &req.cursor {
        None | Some(PageCursor::Keyset(_)) => 0u64,
        Some(PageCursor::Offset(o)) => {
            if *o > MAX_PREVIEW_OFFSET {
                return Err(ConnectorError::invalid_config(
                    "preview offset exceeds maximum of 10000",
                ));
            }
            *o
        }
    };

    let page_size = req.clamped_page_size();
    let db_name = if !req.table.database_name.is_empty() {
        req.table.database_name.as_str()
    } else if !req.table.schema_name.is_empty() {
        req.table.schema_name.as_str()
    } else if let Some(ref db) = config.database {
        db.as_str()
    } else {
        return Err(ConnectorError::invalid_config(
            "preview table requires database_name",
        ));
    };

    if req.table.name.is_empty() {
        return Err(ConnectorError::invalid_config(
            "preview table name must not be empty",
        ));
    }

    run_with_cancel(kill_opts, info.connection_id, cancel, async {
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        let res = preview_inside_tx(
            conn,
            db_name,
            &req.table.name,
            page_size,
            offset,
            req,
            by_index,
            info.kind,
            cancel,
        )
        .await;
        let _ = conn.query_drop("ROLLBACK").await;
        res
    })
    .await
}

#[allow(clippy::too_many_arguments)]
async fn preview_inside_tx(
    conn: &mut Conn,
    db_name: &str,
    table_name: &str,
    page_size: u32,
    offset: u64,
    req: &PreviewRequest,
    by_index: bool,
    kind: ServerKind,
    cancel: &CancellationToken,
) -> Result<PreviewPage, ConnectorError> {
    let table_meta: Option<(Option<u64>,)> = conn
        .exec_first(
            "SELECT TABLE_ROWS
             FROM information_schema.TABLES
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
            (db_name, table_name),
        )
        .await
        .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

    let Some((total_rows_estimate,)) = table_meta else {
        return Err(ConnectorError::new(
            ConnectorErrorCode::TableNotFound,
            "the requested table was not found",
        ));
    };

    let column_rows: Vec<ColumnRow> = conn
        .exec(
            "SELECT COLUMN_NAME, COLUMN_KEY, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, IS_NULLABLE,
                    NUMERIC_SCALE
             FROM information_schema.COLUMNS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY ORDINAL_POSITION",
            (db_name, table_name),
        )
        .await
        .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

    let columns: Vec<PreviewColumn> = column_rows
        .iter()
        .map(|(name, key, data_type, max_chars, _, _)| PreviewColumn {
            name: name.clone(),
            // MySQL also reports a unique index without NULL as `PRI` when there is no primary key.
            is_key: key == "PRI",
            is_float: data_type.eq_ignore_ascii_case("float"),
            max_chars: *max_chars,
        })
        .collect();
    let typed: Vec<paging::Column> = column_rows
        .into_iter()
        .map(
            |(name, _, data_type, max_chars, nullable, scale)| paging::Column {
                name,
                data_type: data_type.to_ascii_lowercase(),
                max_chars,
                nullable: nullable == "YES",
                scale: scale.unwrap_or(0),
            },
        )
        .collect();
    let valid_columns: HashSet<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    let mut order_clauses = Vec::new();
    for spec in &req.sort {
        if !valid_columns.contains(spec.column.as_str()) {
            return Err(ConnectorError::invalid_config(
                "preview sort references an unknown column",
            ));
        }
        let dir = match spec.direction {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        };
        order_clauses.push(format!("t.{} {dir}", quote_ident(&spec.column)));
    }

    let parts = paging::index_parts(conn, db_name, table_name, || cancel.is_cancelled()).await?;
    let key = paging::row_key(&parts, &typed);
    if by_index && !req.sort.is_empty() {
        let [sort] = req.sort.as_slice() else {
            return Err(sort_not_allowed());
        };
        if !paging::sortable(&parts, &key, &typed, kind).contains(&sort.column) {
            return Err(sort_not_allowed());
        }
    }
    let total = matches!(
        req.sort.as_slice(),
        [sort] if paging::unique_columns(&parts, &typed).contains(&sort.column)
    );
    let keyset = Keyset::new(&req.sort, &key, &typed, total);
    match &keyset {
        Some(keyset) => order_clauses = keyset.order_clauses(),
        None if total => {}
        None => order_clauses.extend(tiebreakers(&columns, &req.sort)),
    }
    // A page after a marker is read range by range.
    let ranges = match (&req.cursor, &keyset) {
        (Some(PageCursor::Keyset(token)), Some(keyset)) => keyset.after(token)?,
        // A table with a key is paged by its marker alone.
        (Some(PageCursor::Keyset(_)), None) | (Some(PageCursor::Offset(_)), Some(_)) => {
            return Err(paging::invalid_cursor());
        }
        _ => vec![paging::RangeSql::default()],
    };

    let table = format!("{}.{}", quote_ident(db_name), quote_ident(table_name));
    // The types of the table itself. A shortened value can come back with another type.
    let shown = conn
        .prep(format!("SELECT * FROM {table} LIMIT 0"))
        .await
        .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
        .columns()
        .to_vec();
    let position = |name: &str| shown.iter().position(|column| column.name_str() == name);
    let key_positions: Option<Vec<usize>> = keyset
        .as_ref()
        .and_then(|keyset| keyset.column_names().map(position).collect());
    let select_exprs: Vec<String> = shown
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let name = column.name_str();
            let is_key = key_positions
                .as_ref()
                .is_some_and(|positions| positions.contains(&index));
            typed
                .iter()
                .find(|c| c.name == name)
                .filter(|_| !is_key)
                .map_or_else(
                    || format!("t.{}", quote_ident(&name)),
                    |c| c.select_expr(&name),
                )
        })
        .collect();

    let fetch_limit = u64::from(page_size) + 1;
    let columns = shown.iter().map(result_column_from_mysql).collect();
    let mut rows: Vec<Vec<CellValue>> = Vec::new();
    let mut has_more = false;
    let mut last_key = Vec::new();

    for range in ranges {
        let wanted = fetch_limit.saturating_sub(rows.len() as u64);
        if has_more || wanted == 0 {
            break;
        }
        let order_sql = match order_clauses.get(range.order_from..) {
            Some(clauses) if !clauses.is_empty() => format!(" ORDER BY {}", clauses.join(", ")),
            _ => String::new(),
        };
        let sql = format!(
            "SELECT {} FROM {table} AS t{}{order_sql} LIMIT ? OFFSET ?",
            select_exprs.join(", "),
            range.where_sql
        );
        let mut params = range.params;
        params.push(Value::UInt(wanted));
        params.push(Value::UInt(offset));

        let result = conn
            .exec_iter(&sql, Params::Positional(params))
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        if let Some(mut stream) = result
            .stream_and_drop::<Row>()
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
        {
            while let Some(row) = stream
                .try_next()
                .await
                .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
            {
                if rows.len() >= page_size as usize {
                    has_more = true;
                    break;
                }
                let values = row.unwrap();
                if let Some(positions) = &key_positions {
                    last_key = positions.iter().map(|&i| values[i].clone()).collect();
                }
                let mut cells = Vec::with_capacity(values.len());
                for (col, val) in shown.iter().zip(values) {
                    cells.push(cell_from_mysql(col, val)?);
                }
                rows.push(cells);
            }
        }
    }

    let next_cursor = match &keyset {
        Some(keyset) => has_more.then(|| keyset.marker(&last_key)).flatten(),
        None => {
            let next_offset = offset.saturating_add(rows.len() as u64);
            (has_more && next_offset <= MAX_PREVIEW_OFFSET)
                .then_some(PageCursor::Offset(next_offset))
        }
    };

    Ok(PreviewPage {
        columns,
        rows,
        next_cursor,
        total_rows_estimate,
    })
}

struct PreviewColumn {
    name: String,
    is_key: bool,
    is_float: bool,
    max_chars: Option<u64>,
}

/// Rows with equal sort values have no fixed order, so pages would repeat and skip rows. The key
/// decides between them, or else a digest of the whole row. Only equal rows can then change places.
fn tiebreakers(columns: &[PreviewColumn], sort: &[SortSpec]) -> Vec<String> {
    let key: Vec<&PreviewColumn> = columns.iter().filter(|c| c.is_key).collect();
    if !sort.is_empty() {
        if key.is_empty() {
            return vec![row_digest(columns.iter())];
        }
        if key
            .iter()
            .any(|c| c.max_chars.is_some_and(|max| max > MAX_FULLY_SORTED_CHARS))
        {
            return vec![row_digest(key.into_iter())];
        }
    }
    // Ties go the way of the sort, as the end of an index does.
    let descending = sort
        .first()
        .is_some_and(|spec| spec.direction == SortDirection::Desc);
    let direction = if descending { "DESC" } else { "ASC" };
    key.into_iter()
        .filter(|c| !sort.iter().any(|spec| spec.column == c.name))
        .map(|c| format!("t.{} {direction}", quote_ident(&c.name)))
        .collect()
}

/// One short sort key for any number of columns. Sorting by the columns themselves is not enough:
/// it takes texts for equal that differ only in case or after `max_sort_length` bytes.
fn row_digest<'a>(columns: impl Iterator<Item = &'a PreviewColumn>) -> String {
    let digests: Vec<String> = columns
        .map(|column| {
            let mut value = format!("t.{}", quote_ident(&column.name));
            if column.is_float {
                // The text of a FLOAT is rounded, the text of a DOUBLE is not.
                value.push_str(" + 0e0");
            }
            format!("COALESCE(SHA2({value}, 256), '-')")
        })
        .collect();
    format!("SHA2(CONCAT_WS(',', {}), 256)", digests.join(", "))
}

pub async fn execute_query(
    conn: &mut Conn,
    req: &QueryRequest,
    info: &SessionInfo,
    tx: mpsc::Sender<QueryChunk>,
    cancel: &CancellationToken,
    kill_opts: Opts,
) -> Result<QuerySummary, ConnectorError> {
    let checked = data2dash_sqlguard::check(&req.sql, Dialect::MySql).map_err(map_guard_error)?;
    let mysql_params: Vec<Value> = req
        .params
        .iter()
        .map(param_to_mysql)
        .collect::<Result<Vec<_>, _>>()?;

    let started = Instant::now();

    run_with_cancel(kill_opts.clone(), info.connection_id, cancel, async {
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        let result = conn
            .exec_iter(checked.sql(), Params::Positional(mysql_params))
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        let mut row_count = 0u64;
        let mut bytes_sent = 0u64;
        let mut truncated = None;

        if let Some(mut stream) = result
            .stream_and_drop::<Row>()
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
        {
            let columns: Vec<_> = stream
                .columns_ref()
                .iter()
                .map(result_column_from_mysql)
                .collect();
            let mut pending_columns = Some(columns);
            let mut batch: Vec<Vec<CellValue>> = Vec::with_capacity(STREAM_BATCH_SIZE);

            while let Some(row) = stream
                .try_next()
                .await
                .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
            {
                if row_count as usize >= req.limits.max_rows {
                    truncated = Some(TruncationReason::RowLimit);
                    break;
                }

                let raw_cols = row.columns();
                let values = row.unwrap();
                let mut cells = Vec::with_capacity(values.len());
                let mut row_bytes = 0usize;
                for (col, val) in raw_cols.iter().zip(values) {
                    let cell = cell_from_mysql(col, val)?;
                    row_bytes += estimate_cell_bytes(&cell);
                    cells.push(cell);
                }

                if bytes_sent.saturating_add(row_bytes as u64) > req.limits.max_bytes as u64
                    && row_count > 0
                {
                    truncated = Some(TruncationReason::ByteLimit);
                    break;
                }

                bytes_sent = bytes_sent.saturating_add(row_bytes as u64);
                row_count += 1;
                batch.push(cells);

                if batch.len() >= STREAM_BATCH_SIZE {
                    let chunk = QueryChunk {
                        columns: pending_columns.take(),
                        rows: std::mem::take(&mut batch),
                    };
                    if tx.send(chunk).await.is_err() {
                        return Err(ConnectorError::cancelled());
                    }
                }
            }

            if pending_columns.is_some() || !batch.is_empty() {
                let chunk = QueryChunk {
                    columns: pending_columns.take(),
                    rows: batch,
                };
                if tx.send(chunk).await.is_err() {
                    return Err(ConnectorError::cancelled());
                }
            }
        }

        if truncated.is_some() {
            // Stop any huge unconsumed result set on the server rather than draining it.
            super::session::kill_query(kill_opts, info.connection_id).await;
        } else {
            let _ = conn.query_drop("ROLLBACK").await;
        }

        Ok(QuerySummary {
            row_count,
            bytes_sent,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            truncated,
        })
    })
    .await
}

fn map_guard_error(err: GuardError) -> ConnectorError {
    let code = match err.code {
        GuardErrorCode::EmptyQuery | GuardErrorCode::ParseError | GuardErrorCode::TokenizeError => {
            ConnectorErrorCode::SyntaxError
        }
        _ => ConnectorErrorCode::ReadOnlyViolation,
    };
    let pos = ErrorPosition {
        line: u32::try_from(err.line).unwrap_or(u32::MAX),
        column: u32::try_from(err.column).unwrap_or(u32::MAX),
    };
    ConnectorError::new(code, err.detail).with_position(pos)
}

pub(super) fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}
