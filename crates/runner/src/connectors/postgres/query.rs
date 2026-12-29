//! Read-only preview pagination and SQL-guarded streaming query execution for PostgreSQL.

use std::time::Instant;

use data2dash_protocol::sources::{ConnectorErrorCode, ErrorPosition};
use data2dash_sqlguard::{Dialect, ErrorCode as GuardErrorCode, GuardError};
use tokio::sync::mpsc;
use tokio_postgres::{Statement, Transaction, types::ToSql};

use super::{
    PostgresConfig, require_password,
    tls::{self, map_driver_error_with_sql},
    types::{
        BoundParam, canonical_type_for, decode_row_cells, estimate_cell_bytes,
        is_directly_decodable,
    },
};
use crate::connectors::{
    CellValue, ConnectorContext, ConnectorError, MAX_PREVIEW_OFFSET, PageCursor, PreviewPage,
    PreviewRequest, QueryChunk, QueryRequest, QuerySummary, ResultColumn, SortDirection,
    TruncationReason,
};

const PORTAL_BATCH_SIZE: usize = 256;
const CHUNK_ROWS: usize = 256;

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

pub async fn preview_page(
    ctx: &ConnectorContext<'_>,
    req: &PreviewRequest,
) -> Result<PreviewPage, ConnectorError> {
    let cfg = PostgresConfig::parse(ctx.config)?;
    let password = require_password(ctx)?;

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
                "keyset cursor is not supported by PostgreSQL preview",
            ));
        }
    };
    let page_size = req.clamped_page_size();

    let mut conn = tls::connect(&cfg, password, &ctx.cancel).await?;
    let cancel_handle = conn.cancel_handle.clone();

    let run = async {
        let tx =
            tls::begin_read_only_tx(&mut conn.client, std::time::Duration::from_secs(30)).await?;

        let meta_row = tx
            .query_opt(
                "SELECT c.oid,
                        current_database(),
                        CASE WHEN c.reltuples >= 0 THEN c.reltuples::bigint ELSE NULL END
                 FROM pg_class c
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = $1
                   AND c.relname = $2
                   AND c.relkind IN ('r', 'p', 'v', 'm', 'f')",
                &[&req.table.schema_name, &req.table.name],
            )
            .await
            .map_err(|err| map_driver_error_with_sql(&err, None))?;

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

        let col_rows = tx
            .query(
                "SELECT a.attname, format_type(a.atttypid, a.atttypmod)
                 FROM pg_attribute a
                 WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
                 ORDER BY a.attnum",
                &[&table_oid],
            )
            .await
            .map_err(|err| map_driver_error_with_sql(&err, None))?;

        if col_rows.is_empty() {
            return Err(ConnectorError::new(
                ConnectorErrorCode::TableNotFound,
                "table has no selectable columns",
            ));
        }

        let col_names: Vec<String> = col_rows.iter().map(|r| r.get(0)).collect();
        for sort in &req.sort {
            if !col_names.iter().any(|name| name == &sort.column) {
                return Err(ConnectorError::invalid_config(
                    "sort column does not exist on table",
                ));
            }
        }

        let pk_rows = tx
            .query(
                "SELECT a.attname
                 FROM pg_index i
                 CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS u(attnum, ord)
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = u.attnum
                 WHERE i.indrelid = $1 AND i.indisprimary AND i.indisvalid
                 ORDER BY u.ord",
                &[&table_oid],
            )
            .await
            .map_err(|err| map_driver_error_with_sql(&err, None))?;

        let order_clause = if !req.sort.is_empty() {
            let parts: Vec<String> = req
                .sort
                .iter()
                .map(|s| {
                    let dir = match s.direction {
                        SortDirection::Asc => "ASC",
                        SortDirection::Desc => "DESC",
                    };
                    format!("{} {dir}", quote_ident(&s.column))
                })
                .collect();
            format!(" ORDER BY {}", parts.join(", "))
        } else if !pk_rows.is_empty() {
            let parts: Vec<String> = pk_rows
                .iter()
                .map(|r| format!("{} ASC", quote_ident(r.get(0))))
                .collect();
            format!(" ORDER BY {}", parts.join(", "))
        } else {
            String::new()
        };

        // First probe column types with LIMIT 0 so unknown types can be cast via ::text.
        let probe_sql = format!(
            "SELECT * FROM {}.{} LIMIT 0",
            quote_ident(&req.table.schema_name),
            quote_ident(&req.table.name)
        );
        let probe_stmt = tx
            .prepare(&probe_sql)
            .await
            .map_err(|err| map_driver_error_with_sql(&err, Some(&probe_sql)))?;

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

        let select_exprs: Vec<String> = probe_stmt
            .columns()
            .iter()
            .map(|c| {
                let quoted = quote_ident(c.name());
                if is_directly_decodable(c.type_()) {
                    quoted
                } else {
                    format!("{quoted}::text")
                }
            })
            .collect();

        let fetch_limit = i64::from(page_size) + 1;
        let offset_i64 = i64::try_from(offset)
            .map_err(|_| ConnectorError::invalid_config("preview offset is out of range"))?;

        let page_sql = format!(
            "SELECT {} FROM {}.{}{order_clause} LIMIT $1 OFFSET $2",
            select_exprs.join(", "),
            quote_ident(&req.table.schema_name),
            quote_ident(&req.table.name)
        );

        let raw_rows = tx
            .query(&page_sql, &[&fetch_limit, &offset_i64])
            .await
            .map_err(|err| map_driver_error_with_sql(&err, Some(&page_sql)))?;

        let has_more = raw_rows.len() > page_size as usize;
        let mut rows = Vec::with_capacity(raw_rows.len().min(page_size as usize));
        for row in raw_rows.into_iter().take(page_size as usize) {
            rows.push(decode_row_cells(&row)?);
        }

        let next_offset = offset + rows.len() as u64;
        let next_cursor = (has_more && next_offset <= MAX_PREVIEW_OFFSET)
            .then_some(PageCursor::Offset(next_offset));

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

    let mut conn = tls::connect(&cfg, password, &ctx.cancel).await?;
    let cancel_handle = conn.cancel_handle.clone();

    let run = async {
        let db_tx = tls::begin_read_only_tx(&mut conn.client, timeout).await?;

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
            .map_err(|err| map_driver_error_with_sql(&err, Some(&checked_sql)))?;

        let mut row_count = 0u64;
        let mut bytes_sent = 0u64;
        let mut truncated = None;
        let mut sent_columns = false;
        let mut pending_rows: Vec<Vec<CellValue>> = Vec::with_capacity(CHUNK_ROWS);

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
                .map_err(|err| map_driver_error_with_sql(&err, Some(&checked_sql)))?;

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
                let row_bytes: u64 = cells.iter().map(|c| estimate_cell_bytes(c) as u64).sum();
                if row_count > 0
                    && bytes_sent.saturating_add(row_bytes) > req.limits.max_bytes as u64
                {
                    truncated = Some(TruncationReason::ByteLimit);
                    break 'stream;
                }

                bytes_sent = bytes_sent.saturating_add(row_bytes);
                row_count += 1;
                pending_rows.push(cells);

                if pending_rows.len() >= CHUNK_ROWS {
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
                    if tx_out.send(chunk).await.is_err() {
                        return Err(ConnectorError::cancelled());
                    }
                }

                if row_count >= req.limits.max_rows as u64 {
                    // Check whether one more row remains before deciding truncation.
                    let probe = db_tx
                        .query_portal(&portal, 1)
                        .await
                        .map_err(|err| map_driver_error_with_sql(&err, Some(&checked_sql)))?;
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
        .map_err(|err| map_driver_error_with_sql(&err, Some(checked_sql)))?;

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
        .map_err(|err| map_driver_error_with_sql(&err, Some(checked_sql)))?;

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
