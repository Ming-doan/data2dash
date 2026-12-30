//! Read-only preview pagination and SQL-guarded streaming query execution for PostgreSQL.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use data2dash_protocol::sources::ConnectorErrorCode;
use data2dash_sqlguard::Dialect;
use futures_util::TryStreamExt;
use tokio_postgres::{
    Statement, Transaction,
    types::{Kind, ToSql, Type},
};

use super::{
    PostgresConfig,
    paging::{self, Keyset},
    require_password,
    tls::{
        self, DEFAULT_CONNECT_TIMEOUT, SqlWrapperShift, map_driver_error,
        map_execute_error_with_guard, map_execute_error_with_guard_shifted, map_prepare_error,
        map_prepare_error_shifted,
    },
    types::{
        BoundParam, canonical_type_for, decode_row_to_json, is_directly_decodable,
        numeric_precision_scale,
    },
};
use crate::connectors::{
    ConnectorContext, ConnectorError, DEFAULT_QUERY_MAX_BYTES, Flow, MAX_PREVIEW_OFFSET, OverLimit,
    PageCursor, PreviewPage, PreviewRequest, QueryColumn, QueryParam, QueryRequest, ResultColumn,
    ResultLimits, ResultSink, RowBudget, SortDirection, sort_not_allowed,
};

const PORTAL_BATCH_SIZE: usize = 64;
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn projection_expr(ty: &Type, expr: &str) -> String {
    if is_directly_decodable(ty) {
        return expr.to_owned();
    }
    let mut base = ty;
    while let Kind::Domain(inner) = base.kind() {
        base = inner;
    }
    if matches!(base.kind(), Kind::Array(_)) {
        format!("{expr}::text[]")
    } else {
        format!("{expr}::text")
    }
}

/// The columns of the primary key, or else of the smallest unique index without NULL. Empty when
/// nothing tells all rows apart, as for a view or a table with rows in child tables.
async fn find_row_key(tx: &Transaction<'_>, table_oid: u32) -> Result<Vec<String>, ConnectorError> {
    let row = tx
        .query_opt(
            "SELECT array_agg(a.attname::text ORDER BY u.ord)
             FROM pg_index i
             JOIN pg_class c ON c.oid = i.indrelid
             CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS u(attnum, ord)
             LEFT JOIN pg_attribute a
               ON a.attrelid = i.indrelid AND a.attnum = u.attnum AND a.attnum > 0
             WHERE i.indrelid = $1
               AND i.indisunique
               AND i.indisvalid
               AND i.indpred IS NULL
               AND NOT (c.relkind = 'r' AND c.relhassubclass)
               AND u.ord <= i.indnkeyatts
             GROUP BY i.indexrelid, i.indisprimary, i.indnkeyatts
             HAVING bool_and(
                 a.attnum IS NOT NULL
                 AND a.attnotnull
                 -- PostgreSQL 18 and newer can have a NOT NULL that old rows break.
                 AND NOT EXISTS (
                     SELECT FROM pg_constraint n
                     WHERE n.conrelid = $1
                       AND n.contype = 'n'
                       AND n.conkey = ARRAY[a.attnum]
                       AND NOT n.convalidated
                 )
                 AND (
                     has_table_privilege(current_user, $1, 'SELECT')
                     OR has_column_privilege(current_user, $1, a.attnum, 'SELECT')
                 )
             )
             ORDER BY i.indisprimary DESC, i.indnkeyatts, i.indexrelid
             LIMIT 1",
            &[&table_oid],
        )
        .await
        .map_err(|err| map_driver_error(&err))?;
    Ok(row.map_or_else(Vec::new, |row| row.get(0)))
}

/// One short sort key for all columns, also for types without an order such as `json`.
fn row_digest(columns: &[String]) -> String {
    let columns: Vec<String> = columns
        .iter()
        .map(|column| format!("t.{}", quote_ident(column)))
        .collect();
    format!(
        "sha256(convert_to(ROW({})::text, getdatabaseencoding()))",
        columns.join(", ")
    )
}

pub async fn preview_page(
    ctx: &ConnectorContext<'_>,
    req: &PreviewRequest,
    browse: bool,
) -> Result<PreviewPage, ConnectorError> {
    let cfg = PostgresConfig::parse(ctx.config)?;
    let password = require_password(ctx)?;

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

    let deadline = tokio::time::Instant::now() + PREVIEW_TIMEOUT;
    let connect_budget = DEFAULT_CONNECT_TIMEOUT.min(PREVIEW_TIMEOUT);
    let mut conn = tls::connect(&cfg, password, &ctx.cancel, connect_budget).await?;
    let cancel_handle = conn.cancel_handle.clone();
    let mut drop_guard = CancelOnDrop {
        handle: Some(cancel_handle),
    };
    let rejected = Arc::clone(&conn.rejected);

    let run = async {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "PostgreSQL preview exceeded timeout",
            ));
        }
        let tx = tls::begin_read_only_tx(&mut conn.client, remaining).await?;
        // Each page is a scan of its own. Scans of a large table start where another one is, so
        // pages would repeat and skip rows. The keys of a page marker are read and written as text,
        // which has to keep every digit.
        tx.batch_execute(
            "SET LOCAL synchronize_seqscans = off; SET LOCAL extra_float_digits = 1; \
             SET LOCAL DateStyle = 'ISO'",
        )
        .await
        .map_err(|err| map_driver_error(&err))?;

        let meta_row = tx
            .query_opt(
                "SELECT c.oid,
                        current_database(),
                        CASE
                            WHEN c.relkind = 'p' AND c.reltuples < 0 THEN (
                                SELECT SUM(ch.reltuples)::bigint
                                FROM pg_partition_tree(c.oid) part
                                JOIN pg_class ch ON ch.oid = part.relid
                                WHERE part.isleaf AND ch.reltuples >= 0
                            )
                            WHEN c.reltuples >= 0 THEN c.reltuples::bigint
                            ELSE NULL
                        END
                 FROM pg_class c
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = $1
                   AND c.relname = $2
                   AND c.relkind IN ('r', 'p', 'v', 'm', 'f')",
                &[&req.table.schema_name, &req.table.name],
            )
            .await
            .map_err(|err| map_driver_error(&err))?;

        let Some(meta_row) = meta_row else {
            return Err(ConnectorError::new(
                ConnectorErrorCode::TableNotFound,
                "requested table was not found",
            ));
        };
        let table_oid: u32 = meta_row.get(0);
        let current_db: String = meta_row.get(1);
        if !req.table.database_name.is_empty() && req.table.database_name != current_db {
            return Err(ConnectorError::new(
                ConnectorErrorCode::TableNotFound,
                "requested table belongs to another database",
            ));
        }
        let total_rows_estimate = meta_row
            .get::<_, Option<i64>>(2)
            .and_then(|v| u64::try_from(v).ok());

        // Respect column-level SELECT grants so preview succeeds when the role only reads a subset
        // of columns.
        let col_rows = tx
            .query(
                "SELECT a.attname, format_type(a.atttypid, a.atttypmod),
                        a.attnotnull AND NOT EXISTS (
                            SELECT FROM pg_constraint n
                            WHERE n.conrelid = $1
                              AND n.contype = 'n'
                              AND n.conkey = ARRAY[a.attnum]
                              AND NOT n.convalidated
                        )
                 FROM pg_attribute a
                 WHERE a.attrelid = $1
                   AND a.attnum > 0
                   AND NOT a.attisdropped
                   AND (
                       has_table_privilege(current_user, $1, 'SELECT')
                       OR has_column_privilege(current_user, $1, a.attnum, 'SELECT')
                   )
                 ORDER BY a.attnum",
                &[&table_oid],
            )
            .await
            .map_err(|err| map_driver_error(&err))?;

        if col_rows.is_empty() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::PermissionDenied,
                "table has no selectable columns",
            ));
        }

        let col_names: Vec<String> = col_rows.iter().map(|r| r.get(0)).collect();
        for sort in &req.sort {
            if !col_names.iter().any(|name| name == &sort.column) {
                return Err(ConnectorError::invalid_config(
                    "sort column is not selectable on table",
                ));
            }
        }

        if browse && !req.sort.is_empty() {
            let [sort] = req.sort.as_slice() else {
                return Err(sort_not_allowed());
            };
            if !paging::sortable(&tx, table_oid, &sort.column).await? {
                return Err(sort_not_allowed());
            }
        }

        let key_cols = find_row_key(&tx, table_oid).await?;
        let columns: Vec<paging::Column> = col_rows
            .iter()
            .map(|r| paging::Column {
                name: r.get(0),
                data_type: r.get(1),
                not_null: r.get(2),
            })
            .collect();
        let keyset = Keyset::new(&req.sort, &key_cols, &columns);
        // `t.` sorts by the table column. A bare name would mean the output column, which can be the
        // `::text` form of it.
        let order_clause = if let Some(keyset) = &keyset {
            keyset.order_clause(quote_ident)
        } else if !req.sort.is_empty() {
            let mut parts: Vec<String> = req
                .sort
                .iter()
                .map(|s| {
                    let dir = match s.direction {
                        SortDirection::Asc => "ASC",
                        SortDirection::Desc => "DESC",
                    };
                    format!("t.{} {dir}", quote_ident(&s.column))
                })
                .collect();
            // Rows with equal sort values have no fixed order, so pages would repeat and skip rows.
            // Without a key, a digest of the whole row decides between them.
            parts.push(row_digest(&col_names));
            format!(" ORDER BY {}", parts.join(", "))
        } else {
            // Parallel workers return rows in the order they finish. With an order it does not
            // matter, and they make the sort faster.
            tx.batch_execute("SET LOCAL max_parallel_workers_per_gather = 0")
                .await
                .map_err(|err| map_driver_error(&err))?;
            String::new()
        };
        // Limit and offset are the first two parameters. A page after a marker is read range by
        // range.
        let ranges = match (&req.cursor, &keyset) {
            (Some(PageCursor::Keyset(token)), Some(keyset)) => {
                keyset.after(token, 3, quote_ident)?
            }
            // A table with a key is paged by its marker alone.
            (Some(PageCursor::Keyset(_)), None) | (Some(PageCursor::Offset(_)), Some(_)) => {
                return Err(paging::invalid_cursor());
            }
            _ => vec![(String::new(), Vec::new())],
        };

        let probe_cols: Vec<String> = col_names.iter().map(|c| quote_ident(c)).collect();
        let probe_sql = format!(
            "SELECT {} FROM {}.{} LIMIT 0",
            probe_cols.join(", "),
            quote_ident(&req.table.schema_name),
            quote_ident(&req.table.name)
        );
        let probe_stmt = tx
            .prepare(&probe_sql)
            .await
            .map_err(|err| map_prepare_error(&err, &probe_sql))?;

        let original_cols: Vec<ResultColumn> = probe_stmt
            .columns()
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let data_type = col_rows
                    .get(idx)
                    .map_or_else(|| c.type_().name().to_owned(), |r| r.get::<_, String>(1));
                ResultColumn {
                    name: c.name().to_owned(),
                    data_type,
                    canonical_type: canonical_type_for(c.type_()),
                }
            })
            .collect();

        let width = original_cols.len();
        let mut select_exprs: Vec<String> = probe_stmt
            .columns()
            .iter()
            .map(|c| {
                let column = format!("t.{}", quote_ident(c.name()));
                paging::short_expr(c.type_(), &column)
                    .filter(|_| browse)
                    .unwrap_or_else(|| projection_expr(c.type_(), &column))
            })
            .collect();
        if let Some(keyset) = &keyset {
            select_exprs.extend(keyset.key_exprs(quote_ident));
        }

        let fetch_limit = i64::from(page_size) + 1;
        let offset_i64 = i64::try_from(offset)
            .map_err(|_| ConnectorError::invalid_config("preview offset is out of range"))?;

        let mut budget = RowBudget::new(ResultLimits {
            max_rows: u64::from(page_size),
            max_bytes: DEFAULT_QUERY_MAX_BYTES,
            over: OverLimit::Cut,
        });
        let mut rows = Vec::with_capacity(page_size as usize);
        let mut row_line_buf = Vec::new();
        let mut last_key = Vec::new();
        // Start with 1 row to probe width, then batch up to 16 for normal narrow rows so 100-row
        // giant previews never pull 100 x 4 MB rows into memory before stopping on bytes.
        let mut batch_size: i32 = 1;
        // Rows that are still wanted: one more than the page tells whether there is a next one.
        let mut wanted = fetch_limit;

        'preview: for (where_clause, key_params) in &ranges {
            if wanted <= 0 {
                break;
            }
            let page_sql = format!(
                "SELECT {} FROM {}.{} AS t{where_clause}{order_clause} LIMIT $1 OFFSET $2",
                select_exprs.join(", "),
                quote_ident(&req.table.schema_name),
                quote_ident(&req.table.name)
            );
            let page_stmt = tx
                .prepare(&page_sql)
                .await
                .map_err(|err| map_prepare_error(&err, &page_sql))?;
            let mut params: Vec<&(dyn ToSql + Sync)> = vec![&wanted, &offset_i64];
            params.extend(key_params.iter().map(|p| p as &(dyn ToSql + Sync)));
            let execute_error = |err: tokio_postgres::Error| {
                // A value of a marker that does not fit its column is an error of the marker.
                if !key_params.is_empty()
                    && err.code().is_some_and(|code| code.code().starts_with("22"))
                {
                    paging::invalid_cursor()
                } else {
                    map_execute_error_with_guard(&err, &page_sql, &rejected)
                }
            };
            let portal = tx.bind(&page_stmt, &params).await.map_err(execute_error)?;
            let mut found = 0i64;

            loop {
                let current_batch = batch_size;
                let stream = tx
                    .query_portal_raw(&portal, current_batch)
                    .await
                    .map_err(execute_error)?;
                tokio::pin!(stream);

                let mut fetched = 0usize;
                while let Some(row) = stream.try_next().await.map_err(execute_error)? {
                    fetched += 1;
                    found += 1;
                    let cap = budget.row_byte_cap();
                    if cap == 0 {
                        let _ = budget.on_row_exceeded_cap()?;
                        break 'preview;
                    }
                    match decode_row_to_json(&row, width, &mut row_line_buf, cap)? {
                        Err(_) => {
                            if budget.on_row_exceeded_cap()? == Flow::Stop {
                                break 'preview;
                            }
                        }
                        Ok(()) => {
                            if budget.admit(row_line_buf.len() as u64)? == Flow::Stop {
                                break 'preview;
                            }
                            rows.push(row_line_buf.clone());
                            if let Some(keyset) = &keyset {
                                last_key = (width..width + keyset.len())
                                    .map(|index| row.try_get::<_, Option<String>>(index))
                                    .collect::<Result<_, _>>()
                                    .map_err(|err| map_driver_error(&err))?;
                            }
                            if batch_size == 1 && row_line_buf.len() < 64 * 1024 {
                                batch_size = 16;
                            }
                        }
                    }
                }

                if fetched < current_batch as usize {
                    break;
                }
            }
            wanted -= found;
        }

        let next_cursor = match &keyset {
            Some(keyset) => budget.cut().map(|_| keyset.marker(last_key)),
            None => {
                let next_offset = offset + rows.len() as u64;
                (budget.cut().is_some() && next_offset <= MAX_PREVIEW_OFFSET)
                    .then_some(PageCursor::Offset(next_offset))
            }
        };

        tx.rollback().await.map_err(|err| map_driver_error(&err))?;

        Ok(PreviewPage {
            columns: original_cols,
            rows,
            next_cursor,
            total_rows_estimate,
        })
    };

    let outcome = tokio::select! {
        res = run => res,
        () = ctx.cancel.cancelled() => Err(ConnectorError::cancelled()),
        () = tokio::time::sleep_until(deadline) => Err(ConnectorError::new(
            ConnectorErrorCode::QueryTimeout,
            "PostgreSQL preview exceeded timeout",
        )),
    };

    match outcome {
        Ok(page) => {
            drop_guard.disarm();
            Ok(page)
        }
        Err(err) => {
            let cancel_task = drop_guard.trigger();
            drop(conn);
            if let Some(handle) = cancel_task {
                let _ = handle.await;
            }
            Err(err)
        }
    }
}

pub async fn run_query(
    ctx: &ConnectorContext<'_>,
    req: &QueryRequest,
    sink: &mut dyn ResultSink,
) -> Result<(), ConnectorError> {
    let resolved = req.resolve_for_dialect(Dialect::PostgreSql)?;
    let checked_sql = resolved.sql();

    let cfg = PostgresConfig::parse(ctx.config)?;
    let password = require_password(ctx)?;

    let timeout = req.clamped_timeout();
    let deadline = tokio::time::Instant::now() + timeout;
    let connect_budget = DEFAULT_CONNECT_TIMEOUT.min(timeout);

    let mut conn = tls::connect(&cfg, password, &ctx.cancel, connect_budget).await?;
    let rejected = Arc::clone(&conn.rejected);
    let mut drop_guard = CancelOnDrop {
        handle: Some(conn.cancel_handle.clone()),
    };

    let param_types: Vec<Type> = req
        .params
        .iter()
        .map(|p| match p {
            QueryParam::Date(_) => Type::DATE,
            QueryParam::Decimal(_) => Type::NUMERIC,
            _ => Type::UNKNOWN,
        })
        .collect();

    let query_started = std::sync::atomic::AtomicBool::new(false);
    let run = async {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "PostgreSQL query exceeded timeout",
            ));
        }
        let db_tx = tls::begin_read_only_tx(&mut conn.client, remaining).await?;
        query_started.store(true, Ordering::Release);

        let (stmt, result_columns, shift) =
            prepare_checked_query(&db_tx, checked_sql, &param_types).await?;

        if stmt.params().len() != req.params.len() {
            return Err(ConnectorError::invalid_config(format!(
                "expected {} query parameters, got {}",
                stmt.params().len(),
                req.params.len()
            )));
        }

        let bound_wrappers: Vec<BoundParam<'_>> = req.params.iter().map(BoundParam).collect();
        let bound_refs: Vec<&(dyn ToSql + Sync)> = bound_wrappers
            .iter()
            .map(|p| p as &(dyn ToSql + Sync))
            .collect();

        let portal = db_tx.bind(&stmt, &bound_refs).await.map_err(|err| {
            map_execute_error_with_guard_shifted(&err, checked_sql, shift, &rejected)
        })?;

        sink.columns(result_columns).await?;

        let mut stopped = false;
        let mut row_buf = Vec::new();
        'stream: loop {
            let stream = db_tx
                .query_portal_raw(&portal, PORTAL_BATCH_SIZE as i32)
                .await
                .map_err(|err| {
                    map_execute_error_with_guard_shifted(&err, checked_sql, shift, &rejected)
                })?;
            tokio::pin!(stream);

            let mut fetched = 0usize;
            while let Some(row) = stream.try_next().await.map_err(|err| {
                map_execute_error_with_guard_shifted(&err, checked_sql, shift, &rejected)
            })? {
                fetched += 1;
                let cap = sink.row_byte_cap();
                let flow = if cap == 0 {
                    sink.row_exceeded_cap().await?
                } else {
                    match decode_row_to_json(&row, row.len(), &mut row_buf, cap)? {
                        Ok(()) => sink.row_json(&row_buf).await?,
                        Err(_) => sink.row_exceeded_cap().await?,
                    }
                };
                if flow == Flow::Stop {
                    stopped = true;
                    break 'stream;
                }
            }

            if fetched < PORTAL_BATCH_SIZE {
                break;
            }
        }

        if !stopped {
            drop(portal);
            db_tx
                .rollback()
                .await
                .map_err(|err| map_driver_error(&err))?;
        }
        Ok::<bool, ConnectorError>(stopped)
    };

    let (outcome, cancel_task) = {
        let mut run = std::pin::pin!(run);
        let mut cancelled_by_token = false;
        let mut timed_out = false;
        let mut outcome = tokio::select! {
            res = &mut run => res,
            () = ctx.cancel.cancelled() => {
                cancelled_by_token = true;
                Err(ConnectorError::cancelled())
            }
            () = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                Err(ConnectorError::new(
                    ConnectorErrorCode::QueryTimeout,
                    "PostgreSQL query exceeded timeout",
                ))
            }
        };
        let cancel_task = if cancelled_by_token || timed_out {
            let task = drop_guard.trigger();
            if query_started.load(Ordering::Acquire) {
                // Keep `conn` alive while PostgreSQL handles CancelRequest and confirms backend
                // termination over the query socket (SQLSTATE 57014). If the main socket breaks
                // or times out without 57014 during cancel, report cancel_unconfirmed.
                match tokio::time::timeout(Duration::from_secs(6), &mut run).await {
                    Ok(Ok(stopped)) => {
                        outcome = Ok(stopped);
                    }
                    Ok(Err(run_err)) => {
                        if cancelled_by_token && run_err.code != ConnectorErrorCode::Cancelled {
                            outcome = Err(ConnectorError::cancel_unconfirmed(
                                "could not confirm that the query stopped on PostgreSQL",
                            ));
                        }
                    }
                    Err(_) => {
                        if cancelled_by_token {
                            outcome = Err(ConnectorError::cancel_unconfirmed(
                                "could not confirm that the query stopped on PostgreSQL",
                            ));
                        }
                    }
                }
            }
            task
        } else {
            None
        };
        (outcome, cancel_task)
    };

    match outcome {
        Ok(false) => {
            drop_guard.disarm();
            Ok(())
        }
        Ok(true) => {
            let cancel_task = cancel_task.or_else(|| drop_guard.trigger());
            drop(conn);
            if let Some(handle) = cancel_task {
                let _ = handle.await;
            }
            Ok(())
        }
        Err(err) => {
            let cancel_task = cancel_task.or_else(|| drop_guard.trigger());
            drop(conn);
            if let Some(handle) = cancel_task {
                let _ = handle.await;
            }
            Err(resolved.map_error(err))
        }
    }
}

struct CancelOnDrop {
    handle: Option<tls::PgCancelHandle>,
}

impl CancelOnDrop {
    fn disarm(&mut self) {
        self.handle = None;
    }

    fn trigger(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        self.handle.take().map(tls::PgCancelHandle::spawn_cancel)
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(handle.cancel());
        }
    }
}

async fn prepare_checked_query(
    db_tx: &Transaction<'_>,
    checked_sql: &str,
    param_types: &[Type],
) -> Result<(Statement, Vec<QueryColumn>, Option<SqlWrapperShift>), ConnectorError> {
    let stmt = db_tx
        .prepare_typed(checked_sql, param_types)
        .await
        .map_err(|err| map_prepare_error(&err, checked_sql))?;

    let cols: Vec<QueryColumn> = stmt
        .columns()
        .iter()
        .map(|c| {
            let (precision, scale) = numeric_precision_scale(c.type_(), c.type_modifier());
            QueryColumn {
                name: c.name().to_owned(),
                data_type: c.type_().name().to_owned(),
                canonical_type: canonical_type_for(c.type_()),
                precision,
                scale,
            }
        })
        .collect();

    let needs_text_cast = stmt
        .columns()
        .iter()
        .any(|c| !is_directly_decodable(c.type_()));

    if !needs_text_cast || cols.is_empty() {
        return Ok((stmt, cols, None));
    }

    let aliases: Vec<String> = (0..cols.len()).map(|i| format!("c{i}")).collect();
    let projections: Vec<String> = stmt
        .columns()
        .iter()
        .enumerate()
        .map(|(i, c)| projection_expr(c.type_(), &aliases[i]))
        .collect();

    let leading_trimmed = checked_sql.len() - checked_sql.trim_start().len();
    let leading_trimmed_chars = checked_sql[..leading_trimmed].chars().count();
    let inner = checked_sql.trim().trim_end_matches(';');
    let prefix = format!("SELECT {} FROM (", projections.join(", "));
    let shift = SqlWrapperShift {
        prefix_chars: prefix.chars().count(),
        inner_chars: inner.chars().count(),
        leading_trimmed_chars,
    };
    let wrapped_sql = format!("{prefix}{inner}) AS _d2d_q({})", aliases.join(", "));
    let wrapped_stmt = db_tx
        .prepare_typed(&wrapped_sql, param_types)
        .await
        .map_err(|err| map_prepare_error_shifted(&err, checked_sql, Some(shift)))?;

    Ok((wrapped_stmt, cols, Some(shift)))
}
