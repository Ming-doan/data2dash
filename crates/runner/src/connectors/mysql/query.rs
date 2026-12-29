use std::collections::HashSet;

use data2dash_protocol::sources::ConnectorErrorCode;
use data2dash_sqlguard::Dialect;
use futures_util::TryStreamExt;
use mysql_async::{Conn, Opts, Params, Row, Value, prelude::Queryable};
use tokio_util::sync::CancellationToken;

use super::{
    config::MysqlConfig,
    session::{KillOnDrop, SessionInfo, disconnect_clean, map_driver_error, map_query_error},
    types::{
        cell_from_mysql, decode_mysql_row_to_json, param_to_mysql, query_column_from_mysql,
        result_column_from_mysql,
    },
};
use crate::connectors::{
    CellValue, ConnectorError, DEFAULT_QUERY_MAX_BYTES, Flow, MAX_PREVIEW_OFFSET, OverLimit,
    PageCursor, PreviewPage, PreviewRequest, QueryRequest, ResultLimits, ResultSink, RowBudget,
    SortDirection, SortSpec, map_guard_error,
};

/// The server compares only the first `max_sort_length` bytes of a text, 1024 by default.
const MAX_FULLY_SORTED_CHARS: u64 = 255;

pub async fn execute_preview(
    mut conn: Conn,
    config: &MysqlConfig,
    req: &PreviewRequest,
    info: &SessionInfo,
    cancel: &CancellationToken,
    kill_opts: Opts,
    deadline: tokio::time::Instant,
) -> Result<PreviewPage, ConnectorError> {
    let offset = match &req.cursor {
        None => 0u64,
        Some(PageCursor::Offset(o)) => {
            if *o > MAX_PREVIEW_OFFSET {
                return Err(ConnectorError::invalid_config(
                    "preview offset exceeds maximum of 10000",
                ));
            }
            *o
        }
        Some(PageCursor::Keyset(_)) => {
            return Err(ConnectorError::invalid_config(
                "keyset cursor is not supported by the MySQL connector",
            ));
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

    let mut drop_guard = KillOnDrop::new(kill_opts, info.connection_id);

    let run = async {
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

        let (page, stopped_early) = preview_inside_tx(
            &mut conn,
            db_name,
            &req.table.name,
            page_size,
            offset,
            req,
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
            drop_guard.disarm();
            disconnect_clean(conn).await;
            Ok(page)
        }
        Ok((page, true)) => {
            // Stopped early at the row or byte limit: kill and drop the connection immediately so
            // mysql_async does not drain megabytes of unread rows on ROLLBACK or disconnect.
            let kill_task = drop_guard.trigger();
            drop(conn);
            if let Some(handle) = kill_task {
                let _ = handle.await;
            }
            Ok(page)
        }
        Err(err) => {
            let kill_task = drop_guard.trigger();
            drop(conn);
            if let Some(handle) = kill_task {
                let _ = handle.await;
            }
            if cancel.is_cancelled() {
                Err(ConnectorError::cancelled())
            } else {
                Err(err)
            }
        }
    }
}

async fn preview_inside_tx(
    conn: &mut Conn,
    db_name: &str,
    table_name: &str,
    page_size: u32,
    offset: u64,
    req: &PreviewRequest,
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

    let column_rows: Vec<(String, String, String, Option<u64>)> = conn
        .exec(
            "SELECT COLUMN_NAME, COLUMN_KEY, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH
             FROM information_schema.COLUMNS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY ORDINAL_POSITION",
            (db_name, table_name),
        )
        .await
        .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

    let columns: Vec<PreviewColumn> = column_rows
        .into_iter()
        .map(|(name, key, data_type, max_chars)| PreviewColumn {
            name,
            // MySQL also reports a unique index without NULL as `PRI` when there is no primary key.
            is_key: key == "PRI",
            is_float: data_type.eq_ignore_ascii_case("float"),
            max_chars,
        })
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
        order_clauses.push(format!("{} {dir}", quote_ident(&spec.column)));
    }

    order_clauses.extend(tiebreakers(&columns, &req.sort));

    let order_sql = if order_clauses.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", order_clauses.join(", "))
    };

    let fetch_limit = u64::from(page_size) + 1;
    let sql = format!(
        "SELECT * FROM {}.{}{order_sql} LIMIT ? OFFSET ?",
        quote_ident(db_name),
        quote_ident(table_name)
    );

    let result = conn
        .exec_iter(&sql, (fetch_limit, offset))
        .await
        .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

    let mut columns = Vec::new();
    let mut rows: Vec<Vec<CellValue>> = Vec::new();
    let mut budget = RowBudget::new(ResultLimits {
        max_rows: u64::from(page_size),
        max_bytes: DEFAULT_QUERY_MAX_BYTES,
        over: OverLimit::Cut,
    });
    let mut row_line_buf = Vec::new();
    let mut stopped_early = false;

    if let Some(mut stream) = result
        .stream_and_drop::<Row>()
        .await
        .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
    {
        columns = stream
            .columns_ref()
            .iter()
            .map(result_column_from_mysql)
            .collect();

        while let Some(row) = stream
            .try_next()
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?
        {
            let cap = budget.row_byte_cap();
            if cap == 0 {
                let _ = budget.on_row_exceeded_cap()?;
                stopped_early = true;
                break;
            }
            match decode_mysql_row_to_json(&row, &mut row_line_buf, cap)? {
                Err(_) => {
                    if budget.on_row_exceeded_cap()? == Flow::Stop {
                        stopped_early = true;
                        break;
                    }
                }
                Ok(()) => {
                    if budget.admit(row_line_buf.len() as u64)? == Flow::Stop {
                        stopped_early = true;
                        break;
                    }
                    let raw_cols = row.columns();
                    let values = row.unwrap();
                    let mut cells = Vec::with_capacity(values.len());
                    for (col, val) in raw_cols.iter().zip(values) {
                        cells.push(cell_from_mysql(col, val)?);
                    }
                    rows.push(cells);
                }
            }
        }
    }

    let has_more = budget.cut().is_some();
    let next_offset = offset.saturating_add(rows.len() as u64);
    let next_cursor =
        (has_more && next_offset <= MAX_PREVIEW_OFFSET).then_some(PageCursor::Offset(next_offset));

    Ok((
        PreviewPage {
            columns,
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
    key.into_iter()
        .filter(|c| !sort.iter().any(|spec| spec.column == c.name))
        .map(|c| format!("{} ASC", quote_ident(&c.name)))
        .collect()
}

/// One short sort key for any number of columns. Sorting by the columns themselves is not enough:
/// it takes texts for equal that differ only in case or after `max_sort_length` bytes.
fn row_digest<'a>(columns: impl Iterator<Item = &'a PreviewColumn>) -> String {
    let digests: Vec<String> = columns
        .map(|column| {
            let mut value = quote_ident(&column.name);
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
    let checked = data2dash_sqlguard::check(&req.sql, Dialect::MySql).map_err(map_guard_error)?;
    let mysql_params: Vec<Value> = req
        .params
        .iter()
        .map(param_to_mysql)
        .collect::<Result<Vec<_>, _>>()?;

    let mut drop_guard = KillOnDrop::new(kill_opts, info.connection_id);

    let run = async {
        let sql = checked.sql();
        conn.query_drop("START TRANSACTION READ ONLY")
            .await
            .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;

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
                    match decode_mysql_row_to_json(&row, &mut row_buf, cap)? {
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

        if !stopped {
            conn.query_drop("ROLLBACK")
                .await
                .map_err(|e| map_driver_error(e, cancel.is_cancelled()))?;
        }

        Ok::<bool, ConnectorError>(stopped)
    };

    let outcome = tokio::select! {
        res = run => res,
        () = cancel.cancelled() => Err(ConnectorError::cancelled()),
        () = tokio::time::sleep_until(deadline) => Err(ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "query exceeded execution time limit",
        )),
    };

    match outcome {
        Ok(false) => {
            drop_guard.disarm();
            disconnect_clean(conn).await;
            Ok(())
        }
        Ok(true) => {
            let kill_task = drop_guard.trigger();
            drop(conn);
            if let Some(handle) = kill_task {
                let _ = handle.await;
            }
            Ok(())
        }
        Err(err) => {
            let kill_task = drop_guard.trigger();
            drop(conn);
            if let Some(handle) = kill_task {
                let _ = handle.await;
            }
            if cancel.is_cancelled() {
                Err(ConnectorError::cancelled())
            } else {
                Err(err)
            }
        }
    }
}

fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}
