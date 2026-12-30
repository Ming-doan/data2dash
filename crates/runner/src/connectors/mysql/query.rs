use std::collections::HashSet;

use data2dash_protocol::sources::ConnectorErrorCode;
use data2dash_sqlguard::Dialect;
use futures_util::TryStreamExt;
use mysql_async::{Conn, Opts, Params, Row, Value, prelude::Queryable};
use tokio_util::sync::CancellationToken;

use super::{
    config::MysqlConfig,
    paging::{self, Keyset},
    session::{
        KillOnDrop, RunningQuery, ServerKind, SessionInfo, disconnect_clean, map_driver_error,
        map_query_error,
    },
    types::{
        decode_mysql_row_to_json, param_to_mysql, query_column_from_mysql, result_column_from_mysql,
    },
};
use crate::connectors::{
    ConnectorError, DEFAULT_QUERY_MAX_BYTES, Flow, MAX_PREVIEW_OFFSET, OverLimit, PageCursor,
    PreviewPage, PreviewRequest, QueryRequest, ResultLimits, ResultSink, RowBudget, SortDirection,
    SortSpec, sort_not_allowed,
};

/// Name, key, type, length, whether NULL may be in it, and digits after the point of a column.
type ColumnRow = (String, String, String, Option<u64>, String, Option<u32>);

/// The server compares only the first `max_sort_length` bytes of a text, 1024 by default.
const MAX_FULLY_SORTED_CHARS: u64 = 255;

#[allow(clippy::too_many_arguments)]
pub async fn execute_preview(
    conn: Conn,
    config: &MysqlConfig,
    req: &PreviewRequest,
    browse: bool,
    info: &SessionInfo,
    cancel: &CancellationToken,
    kill_opts: Opts,
    deadline: tokio::time::Instant,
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

    let mut running = RunningQuery::new(conn, kill_opts, info.connection_id);

    let run = async {
        let conn = running.conn();
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        let (page, stopped_early) = preview_inside_tx(
            conn,
            db_name,
            &req.table.name,
            page_size,
            offset,
            req,
            browse,
            info.kind,
            cancel,
        )
        .await?;

        if !stopped_early {
            conn.query_drop("ROLLBACK")
                .await
                .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        }
        Ok::<(PreviewPage, bool), ConnectorError>((page, stopped_early))
    };

    let outcome = tokio::select! {
        res = run => res,
        () = cancel.cancelled() => Err(ConnectorError::cancelled()),
        () = tokio::time::sleep_until(deadline) => Err(ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "MySQL preview exceeded timeout",
        )),
    };

    match outcome {
        Ok((page, false)) => {
            if let Some(conn) = running.finish() {
                disconnect_clean(conn).await;
            }
            Ok(page)
        }
        Ok((page, true)) => {
            // Stopped early at the row or byte limit: kill, so that mysql_async does not drain
            // megabytes of unread rows on ROLLBACK or disconnect.
            running.kill().await;
            Ok(page)
        }
        Err(err) => {
            running.kill().await;
            if cancel.is_cancelled() {
                Err(ConnectorError::cancelled())
            } else {
                Err(err)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn preview_inside_tx(
    conn: &mut Conn,
    db_name: &str,
    table_name: &str,
    page_size: u32,
    offset: u64,
    req: &PreviewRequest,
    browse: bool,
    kind: ServerKind,
    cancel: &CancellationToken,
) -> Result<(PreviewPage, bool), ConnectorError> {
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
    if browse && !req.sort.is_empty() {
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
                .filter(|_| browse && !is_key)
                .map_or_else(
                    || format!("t.{}", quote_ident(&name)),
                    |c| c.select_expr(&name),
                )
        })
        .collect();

    let mut rows: Vec<Vec<u8>> = Vec::new();
    let mut budget = RowBudget::new(ResultLimits {
        max_rows: u64::from(page_size),
        max_bytes: DEFAULT_QUERY_MAX_BYTES,
        over: OverLimit::Cut,
    });
    let mut row_line_buf = Vec::new();
    let mut last_key = Vec::new();
    let mut stopped_early = false;
    // Rows that are still wanted: one more than the page tells whether there is a next one.
    let mut wanted = u64::from(page_size) + 1;

    'preview: for range in ranges {
        if wanted == 0 {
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

        let Some(mut stream) = result
            .stream_and_drop::<Row>()
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
        else {
            continue;
        };
        while let Some(row) = stream
            .try_next()
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
        {
            wanted = wanted.saturating_sub(1);
            let cap = budget.row_byte_cap();
            if cap == 0 {
                let _ = budget.on_row_exceeded_cap()?;
                stopped_early = true;
                break 'preview;
            }
            match decode_mysql_row_to_json(&row, &shown, &mut row_line_buf, cap)? {
                Err(_) => {
                    if budget.on_row_exceeded_cap()? == Flow::Stop {
                        stopped_early = true;
                        break 'preview;
                    }
                }
                Ok(()) => {
                    if budget.admit(row_line_buf.len() as u64)? == Flow::Stop {
                        stopped_early = true;
                        break 'preview;
                    }
                    rows.push(row_line_buf.clone());
                    if let Some(positions) = &key_positions {
                        last_key = positions
                            .iter()
                            .map(|&index| row.as_ref(index).cloned().unwrap_or(Value::NULL))
                            .collect();
                    }
                }
            }
        }
    }

    let has_more = budget.cut().is_some();
    let next_cursor = match &keyset {
        Some(keyset) => has_more.then(|| keyset.marker(&last_key)).flatten(),
        None => {
            let next_offset = offset.saturating_add(rows.len() as u64);
            (has_more && next_offset <= MAX_PREVIEW_OFFSET)
                .then_some(PageCursor::Offset(next_offset))
        }
    };

    Ok((
        PreviewPage {
            columns: shown.iter().map(result_column_from_mysql).collect(),
            rows,
            next_cursor,
            total_rows_estimate,
        },
        stopped_early,
    ))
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
    mut conn: Conn,
    req: &QueryRequest,
    info: &SessionInfo,
    sink: &mut dyn ResultSink,
    cancel: &CancellationToken,
    kill_opts: Opts,
    deadline: tokio::time::Instant,
) -> Result<(), ConnectorError> {
    let resolved = req.resolve_for_dialect(Dialect::MySql)?;
    let sql = resolved.sql();
    let mysql_params: Vec<Value> = req
        .params
        .iter()
        .map(param_to_mysql)
        .collect::<Result<Vec<_>, _>>()?;

    let mut drop_guard = KillOnDrop::new(kill_opts, info.connection_id);
    let query_in_flight = std::sync::atomic::AtomicBool::new(false);

    let run = async {
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        query_in_flight.store(true, std::sync::atomic::Ordering::Release);
        let result = conn
            .exec_iter(sql, Params::Positional(mysql_params))
            .await
            .map_err(|e| map_query_error(e, sql, cancel.is_cancelled()))?;

        let mut stopped = false;

        if let Some(mut stream) = result
            .stream_and_drop::<Row>()
            .await
            .map_err(|e| map_query_error(e, sql, cancel.is_cancelled()))?
        {
            let columns: Vec<_> = stream
                .columns_ref()
                .iter()
                .map(query_column_from_mysql)
                .collect();
            sink.columns(columns).await?;

            let mut row_buf = Vec::new();
            while let Some(row) = stream
                .try_next()
                .await
                .map_err(|e| map_query_error(e, sql, cancel.is_cancelled()))?
            {
                let cap = sink.row_byte_cap();
                let flow = if cap == 0 {
                    sink.row_exceeded_cap().await?
                } else {
                    match decode_mysql_row_to_json(&row, row.columns_ref(), &mut row_buf, cap)? {
                        Ok(()) => sink.row_json(&row_buf).await?,
                        Err(_) => sink.row_exceeded_cap().await?,
                    }
                };
                if flow == Flow::Stop {
                    stopped = true;
                    break;
                }
            }
        } else {
            sink.columns(Vec::new()).await?;
        }
        query_in_flight.store(false, std::sync::atomic::Ordering::Release);

        if !stopped {
            conn.query_drop("ROLLBACK")
                .await
                .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        }

        Ok::<bool, ConnectorError>(stopped)
    };

    let (outcome, kill_task) = {
        let mut run = std::pin::pin!(run);
        let mut cancelled_by_token = false;
        let mut timed_out = false;
        let mut outcome = tokio::select! {
            res = &mut run => res,
            () = cancel.cancelled() => {
                cancelled_by_token = true;
                Err(ConnectorError::cancelled())
            }
            () = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                Err(ConnectorError::new(
                    ConnectorErrorCode::QueryTimeout,
                    "query exceeded execution time limit",
                ))
            }
        };
        let kill_task = if cancelled_by_token || timed_out {
            let task = drop_guard.trigger();
            // Keep `conn` open until MySQL reports ER_QUERY_INTERRUPTED (1317) or timeout (3024/1969)
            // when a statement is actively executing; never confirm cancel if KILL QUERY could not stop it.
            if query_in_flight.load(std::sync::atomic::Ordering::Acquire) {
                match tokio::time::timeout(std::time::Duration::from_secs(6), &mut run).await {
                    Ok(Ok(stopped)) => {
                        outcome = Ok(stopped);
                    }
                    Ok(Err(run_err)) => {
                        if cancelled_by_token && run_err.code != ConnectorErrorCode::Cancelled {
                            outcome = Err(ConnectorError::cancel_unconfirmed(
                                "could not confirm that the query stopped on MySQL",
                            ));
                        }
                    }
                    Err(_) => {
                        if cancelled_by_token {
                            outcome = Err(ConnectorError::cancel_unconfirmed(
                                "could not confirm that the query stopped on MySQL",
                            ));
                        }
                    }
                }
            }
            task
        } else {
            None
        };
        (outcome, kill_task)
    };

    match outcome {
        Ok(false) => {
            drop_guard.disarm();
            disconnect_clean(conn).await;
            Ok(())
        }
        Ok(true) => {
            let kill_task = kill_task.or_else(|| drop_guard.trigger());
            if let Some(handle) = kill_task {
                let _ = handle.await;
            }
            drop(conn);
            Ok(())
        }
        Err(err) => {
            let kill_task = kill_task.or_else(|| drop_guard.trigger());
            if let Some(handle) = kill_task {
                let _ = handle.await;
            }
            drop(conn);
            Err(resolved.map_error(err))
        }
    }
}

pub(super) fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}
