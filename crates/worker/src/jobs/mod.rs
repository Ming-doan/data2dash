mod parquet;
mod rows;
mod tables;

use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use data2dash_protocol::{
    files::FileFormat,
    worker::{ImportedTable, Job, JobRequest, Reply},
};

use crate::{
    engine,
    error::{JobError, Result},
    sandbox, sqlite,
};

/// Does one job. The process is locked already.
pub fn run(request: &JobRequest) -> Reply {
    match &request.job {
        Job::SqliteTest {
            path,
            expected_id,
            timeout_ms,
            ..
        } => {
            let timeout = sqlite::clamped_timeout(*timeout_ms);
            return sqlite::reply_or_error(
                sqlite::test_connection(path, *expected_id, request.memory_bytes, timeout),
                Reply::SqliteTest,
            );
        }
        Job::SqliteDiscover {
            path,
            expected_id,
            timeout_ms,
            ..
        } => {
            let timeout = sqlite::clamped_timeout(*timeout_ms);
            return sqlite::reply_or_error(
                sqlite::discover(path, *expected_id, request.memory_bytes, timeout),
                Reply::SqliteDiscovered,
            );
        }
        Job::SqlitePage {
            path,
            expected_id,
            table,
            offset,
            limit,
            sort,
            after,
            by_index,
            timeout_ms,
            ..
        } => {
            let timeout = sqlite::clamped_timeout(*timeout_ms);
            return sqlite::reply_or_error(
                sqlite::preview_page(
                    path,
                    *expected_id,
                    table,
                    *offset,
                    *limit,
                    sort,
                    after.as_deref(),
                    *by_index,
                    request.memory_bytes,
                    timeout,
                ),
                Reply::SqliteRows,
            );
        }
        Job::SqliteQuery {
            path,
            expected_id,
            sql,
            params,
            max_rows,
            max_bytes,
            timeout_ms,
            ..
        } => {
            let timeout = sqlite::clamped_timeout(*timeout_ms);
            return sqlite::reply_or_error(
                sqlite::query(
                    path,
                    *expected_id,
                    sql,
                    params,
                    *max_rows,
                    *max_bytes,
                    request.memory_bytes,
                    timeout,
                ),
                Reply::SqliteRows,
            );
        }
        _ => {}
    }

    match dispatch(request) {
        Ok(reply) => reply,
        Err(JobError::File(error)) => Reply::File(error),
        Err(JobError::Query(message)) => Reply::Query(message),
    }
}

fn dispatch(request: &JobRequest) -> Result<Reply> {
    let inputs = sandbox::inputs(&request.job);
    let connection = engine::open(&request.work, request.memory_bytes, &inputs)?;
    let work = request.work.as_path();
    match &request.job {
        Job::Preview(source) if source.format == FileFormat::Parquet => {
            parquet::preview(&connection, source).map(Reply::Preview)
        }
        Job::Preview(source) => tables::preview(&connection, source, work).map(Reply::Preview),
        Job::Import { source, out } => {
            let imported = if source.format == FileFormat::Parquet {
                parquet::import(&connection, source, out)?
            } else {
                tables::import(&connection, source, work, out)?
            };
            share(out, &imported)?;
            Ok(Reply::Imported(imported))
        }
        Job::Page {
            table,
            offset,
            limit,
            sort,
        } => rows::page(&connection, table, *offset, *limit, sort).map(Reply::Rows),
        Job::Query {
            tables,
            sql,
            params,
            max_rows,
            max_bytes,
        } => {
            let limits = rows::Limits {
                rows: *max_rows,
                bytes: *max_bytes,
                cell_bytes: usize::MAX,
            };
            rows::query(&connection, tables, sql, params, limits).map(Reply::Rows)
        }
        Job::SqliteTest { .. }
        | Job::SqliteDiscover { .. }
        | Job::SqlitePage { .. }
        | Job::SqliteQuery { .. } => unreachable!("handled above"),
    }
}

/// The runner is another user and takes the files. The folders above keep everyone else out.
fn share(out: &Path, tables: &[ImportedTable]) -> Result<()> {
    for table in tables {
        fs::set_permissions(out.join(&table.file), fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}
