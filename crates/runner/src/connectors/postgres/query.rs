//! Read-only preview pagination and SQL-guarded streaming query execution for PostgreSQL.

use std::time::{Duration, Instant};

use data2dash_protocol::sources::{ConnectorErrorCode, ErrorPosition};
use data2dash_sqlguard::{Dialect, ErrorCode as GuardErrorCode, GuardError};
use tokio::sync::mpsc;
use tokio_postgres::{Statement, Transaction, types::ToSql};

use super::{
    PostgresConfig,
    paging::{self, Keyset},
    require_password,
    tls::{self, DEFAULT_CONNECT_TIMEOUT, map_driver_error, map_execute_error, map_prepare_error},
    types::{
        BoundParam, canonical_type_for, decode_row_cells, estimate_cell_bytes,
        is_directly_decodable,
    },
};
use crate::connectors::{
    CellValue, ConnectorContext, ConnectorError, DEFAULT_QUERY_MAX_BYTES, MAX_PREVIEW_OFFSET,
    PageCursor, PreviewPage, PreviewRequest, QueryChunk, QueryRequest, QuerySummary, ResultColumn,
    SortDirection, TruncationReason, sort_not_allowed,
};

const PORTAL_BATCH_SIZE: usize = 256;
const CHUNK_ROWS: usize = 256;
const CHUNK_BYTES: usize = 64 * 1024;
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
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
    by_index: bool,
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

    let run = async {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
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

        if by_index && !req.sort.is_empty() {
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
                paging::short_expr(c.type_(), &column).unwrap_or(column)
            })
            .collect();
        if let Some(keyset) = &keyset {
            select_exprs.extend(keyset.key_exprs(quote_ident));
        }

        let fetch_limit = i64::from(page_size) + 1;
        let offset_i64 = i64::try_from(offset)
            .map_err(|_| ConnectorError::invalid_config("preview offset is out of range"))?;

        let mut raw_rows = Vec::new();
        for (where_clause, key_params) in &ranges {
            let wanted = fetch_limit - i64::try_from(raw_rows.len()).unwrap_or(fetch_limit);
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
            let found = tx.query(&page_stmt, &params).await.map_err(|err| {
                // A value of a marker that does not fit its column is an error of the marker.
                if !key_params.is_empty()
                    && err.code().is_some_and(|code| code.code().starts_with("22"))
                {
                    paging::invalid_cursor()
                } else {
                    map_execute_error(&err, &page_sql)
                }
            })?;
            raw_rows.extend(found);
        }

        let has_more_rows = raw_rows.len() > page_size as usize;
        let mut rows = Vec::with_capacity(raw_rows.len().min(page_size as usize));
        let mut total_bytes = 0usize;
        let mut stopped_by_bytes = false;

        let mut last_key = Vec::new();

        for row in raw_rows.into_iter().take(page_size as usize) {
            let mut cells = decode_row_cells(&row)?;
            let key: Vec<Option<String>> = cells
                .split_off(width)
                .into_iter()
                .map(|cell| match cell {
                    CellValue::Text(text) => Some(text),
                    _ => None,
                })
                .collect();
            let row_bytes: usize = cells.iter().map(estimate_cell_bytes).sum();
            if total_bytes.saturating_add(row_bytes) > DEFAULT_QUERY_MAX_BYTES {
                if rows.is_empty() {
                    return Err(ConnectorError::invalid_config(
                        "preview row exceeds maximum allowed byte size",
                    ));
                }
                stopped_by_bytes = true;
                break;
            }
            total_bytes = total_bytes.saturating_add(row_bytes);
            rows.push(cells);
            last_key = key;
        }

        let more = has_more_rows || stopped_by_bytes;
        let next_cursor = match &keyset {
            Some(keyset) => {
                (more && last_key.len() == keyset.len()).then(|| keyset.marker(last_key))
            }
            None => {
                let next_offset = offset + rows.len() as u64;
                (more && next_offset <= MAX_PREVIEW_OFFSET)
                    .then_some(PageCursor::Offset(next_offset))
            }
        };

        let _ = tx.rollback().await;

        Ok(PreviewPage {
            columns: original_cols,
            rows,
            next_cursor,
            total_rows_estimate,
        })
    };

    tokio::select! {
        res = run => res,
        () = ctx.cancel.cancelled() => {
            cancel_handle.cancel().await;
            Err(ConnectorError::cancelled())
        }
        () = tokio::time::sleep_until(deadline) => {
            cancel_handle.cancel().await;
            Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "PostgreSQL preview exceeded timeout",
            ))
        }
    }
}

pub async fn run_query(
    ctx: &ConnectorContext<'_>,
    req: &QueryRequest,
    tx_out: mpsc::Sender<QueryChunk>,
) -> Result<QuerySummary, ConnectorError> {
    let checked =
        data2dash_sqlguard::check(&req.sql, Dialect::PostgreSql).map_err(map_guard_error)?;
    let checked_sql = checked.sql().to_owned();

    let cfg = PostgresConfig::parse(ctx.config)?;
    let password = require_password(ctx)?;

    let timeout = req.limits.clamped_timeout();
    let started = Instant::now();
    let deadline = tokio::time::Instant::from_std(started) + timeout;
    let connect_budget = DEFAULT_CONNECT_TIMEOUT.min(timeout);

    let mut conn = tls::connect(&cfg, password, &ctx.cancel, connect_budget).await?;
    let cancel_handle = conn.cancel_handle.clone();

    let run = async {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "PostgreSQL query exceeded timeout",
            ));
        }
        let db_tx = tls::begin_read_only_tx(&mut conn.client, remaining).await?;

        let (stmt, result_columns) = prepare_checked_query(&db_tx, &checked_sql).await?;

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

        let portal = db_tx
            .bind(&stmt, &bound_refs)
            .await
            .map_err(|err| map_execute_error(&err, &checked_sql))?;

        let mut row_count = 0u64;
        let mut bytes_sent = 0u64;
        let mut truncated = None;
        let mut sent_columns = false;
        let mut pending_rows: Vec<Vec<CellValue>> = Vec::with_capacity(CHUNK_ROWS);
        let mut pending_bytes = 0usize;

        'stream: loop {
            let remaining_rows = req.limits.max_rows.saturating_sub(row_count as usize);
            let ask = if remaining_rows == 0 {
                1
            } else {
                remaining_rows.min(PORTAL_BATCH_SIZE)
            };
            let ask_i32 = i32::try_from(ask).unwrap_or(PORTAL_BATCH_SIZE as i32);

            let batch = db_tx
                .query_portal(&portal, ask_i32)
                .await
                .map_err(|err| map_execute_error(&err, &checked_sql))?;

            if batch.is_empty() {
                break;
            }

            if remaining_rows == 0 {
                truncated = Some(TruncationReason::RowLimit);
                break;
            }

            let fetched = batch.len();
            for row in batch {
                let cells = decode_row_cells(&row)?;
                let row_bytes = cells.iter().map(estimate_cell_bytes).sum::<usize>();
                if bytes_sent.saturating_add(row_bytes as u64) > req.limits.max_bytes as u64 {
                    truncated = Some(TruncationReason::ByteLimit);
                    break 'stream;
                }

                bytes_sent = bytes_sent.saturating_add(row_bytes as u64);
                row_count += 1;
                pending_bytes = pending_bytes.saturating_add(row_bytes);
                pending_rows.push(cells);

                if pending_rows.len() >= CHUNK_ROWS || pending_bytes >= CHUNK_BYTES {
                    let chunk_cols = if sent_columns {
                        None
                    } else {
                        sent_columns = true;
                        Some(result_columns.clone())
                    };
                    let chunk = QueryChunk {
                        columns: chunk_cols,
                        rows: std::mem::take(&mut pending_rows),
                    };
                    pending_bytes = 0;
                    if tx_out.send(chunk).await.is_err() {
                        return Err(ConnectorError::cancelled());
                    }
                }

                if row_count >= req.limits.max_rows as u64 {
                    let probe = db_tx
                        .query_portal(&portal, 1)
                        .await
                        .map_err(|err| map_execute_error(&err, &checked_sql))?;
                    if !probe.is_empty() {
                        truncated = Some(TruncationReason::RowLimit);
                    }
                    break 'stream;
                }
            }

            if fetched < ask {
                break;
            }
        }

        if !pending_rows.is_empty() || !sent_columns {
            let chunk_cols = if sent_columns {
                None
            } else {
                Some(result_columns)
            };
            let chunk = QueryChunk {
                columns: chunk_cols,
                rows: pending_rows,
            };
            if tx_out.send(chunk).await.is_err() {
                return Err(ConnectorError::cancelled());
            }
        }

        drop(portal);
        let _ = db_tx.rollback().await;

        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(QuerySummary {
            row_count,
            bytes_sent,
            elapsed_ms,
            truncated,
        })
    };

    tokio::select! {
        res = run => res,
        () = ctx.cancel.cancelled() => {
            cancel_handle.cancel().await;
            Err(ConnectorError::cancelled())
        }
        () = tokio::time::sleep_until(deadline) => {
            cancel_handle.cancel().await;
            Err(ConnectorError::new(
                ConnectorErrorCode::QueryTimeout,
                "PostgreSQL query exceeded timeout",
            ))
        }
    }
}

async fn prepare_checked_query(
    db_tx: &Transaction<'_>,
    checked_sql: &str,
) -> Result<(Statement, Vec<ResultColumn>), ConnectorError> {
    let stmt = db_tx
        .prepare(checked_sql)
        .await
        .map_err(|err| map_prepare_error(&err, checked_sql))?;

    let cols: Vec<ResultColumn> = stmt
        .columns()
        .iter()
        .map(|c| ResultColumn {
            name: c.name().to_owned(),
            data_type: c.type_().name().to_owned(),
            canonical_type: canonical_type_for(c.type_()),
        })
        .collect();

    let needs_text_cast = stmt
        .columns()
        .iter()
        .any(|c| !is_directly_decodable(c.type_()));

    if !needs_text_cast || cols.is_empty() {
        return Ok((stmt, cols));
    }

    let aliases: Vec<String> = (0..cols.len()).map(|i| format!("c{i}")).collect();
    let projections: Vec<String> = stmt
        .columns()
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let alias = &aliases[i];
            if is_directly_decodable(c.type_()) {
                alias.clone()
            } else {
                format!("{alias}::text")
            }
        })
        .collect();

    let wrapped_sql = format!(
        "SELECT {} FROM ({}) AS _d2d_q({})",
        projections.join(", "),
        checked_sql.trim().trim_end_matches(';'),
        aliases.join(", ")
    );
    let wrapped_stmt = db_tx
        .prepare(&wrapped_sql)
        .await
        .map_err(|err| map_prepare_error(&err, checked_sql))?;

    Ok((wrapped_stmt, cols))
}

fn map_guard_error(err: GuardError) -> ConnectorError {
    let code = match err.code {
        GuardErrorCode::EmptyQuery | GuardErrorCode::TokenizeError | GuardErrorCode::ParseError => {
            ConnectorErrorCode::SyntaxError
        }
        _ => ConnectorErrorCode::ReadOnlyViolation,
    };
    let line = u32::try_from(err.line).unwrap_or(u32::MAX);
    let column = u32::try_from(err.column).unwrap_or(u32::MAX);
    ConnectorError::new(code, err.detail)
        .with_position(ErrorPosition { line, column })
        .with_hint(err.message_key)
}
