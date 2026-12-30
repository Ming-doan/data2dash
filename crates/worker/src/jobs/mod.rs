mod parquet;
mod rows;
mod tables;

use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

use data2dash_protocol::{
    files::FileFormat,
    worker::{ImportedTable, Job, JobRequest, Reply, StreamEnd},
};

use crate::{
    engine,
    error::{JobError, Result},
    sandbox, sqlite,
    stream::write_control_line,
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
        Job::Page { .. } | Job::Query { .. } | Job::SqlitePage { .. } | Job::SqliteQuery { .. } => {
            unreachable!("use run_stream for query and preview jobs")
        }
        _ => {}
    }

    match dispatch(request) {
        Ok(reply) => reply,
        Err(JobError::File(error)) => Reply::File(error),
        Err(JobError::Query {
            kind: data2dash_protocol::worker::QueryErrorKind::Unsupported,
            message,
            ..
        }) => Reply::Unsupported(message),
        Err(JobError::Query { message, .. }) => Reply::Query(message),
    }
}

/// Executes a streaming query or preview job (`Job::Page`, `Job::Query`, `Job::SqlitePage`, or
/// `Job::SqliteQuery`), writing NDJSON lines directly to `out`.
pub fn run_stream(request: &JobRequest, out: &mut dyn io::Write) -> io::Result<()> {
    match &request.job {
        Job::SqlitePage {
            path,
            expected_id,
            table,
            offset,
            limit,
            sort,
            by_index,
            after,
            timeout_ms,
            ..
        } => {
            let timeout = sqlite::clamped_timeout(*timeout_ms);
            sqlite::stream_page(
                path,
                *expected_id,
                table,
                *offset,
                *limit,
                sort,
                *by_index,
                after.as_deref(),
                request.memory_bytes,
                timeout,
                out,
            )
        }
        Job::SqliteQuery {
            path,
            expected_id,
            sql,
            params,
            timeout_ms,
            ..
        } => {
            let timeout = sqlite::clamped_timeout(*timeout_ms);
            sqlite::stream_query(
                path,
                *expected_id,
                sql,
                params,
                request.memory_bytes,
                timeout,
                out,
            )
        }
        Job::Page {
            table,
            offset,
            limit,
            sort,
            short,
        } => {
            let inputs = sandbox::inputs(&request.job);
            match engine::open(&request.work, request.memory_bytes, &inputs).map_err(JobError::from)
            {
                Ok(connection) => {
                    rows::stream_page(&connection, table, *offset, *limit, sort, *short, out)
                }
                Err(JobError::File(error)) => {
                    write_control_line(out, &StreamEnd::FileError { error })
                }
                Err(JobError::Query {
                    kind,
                    message,
                    position,
                }) => write_control_line(
                    out,
                    &StreamEnd::QueryError {
                        kind,
                        message,
                        position,
                    },
                ),
            }
        }
        Job::Query {
            tables,
            sql,
            params,
        } => {
            let inputs = sandbox::inputs(&request.job);
            match engine::open(&request.work, request.memory_bytes, &inputs).map_err(JobError::from)
            {
                Ok(connection) => rows::stream_query(&connection, tables, sql, params, out),
                Err(JobError::File(error)) => {
                    write_control_line(out, &StreamEnd::FileError { error })
                }
                Err(JobError::Query {
                    kind,
                    message,
                    position,
                }) => write_control_line(
                    out,
                    &StreamEnd::QueryError {
                        kind,
                        message,
                        position,
                    },
                ),
            }
        }
        _ => unreachable!("run_stream only supports streaming query and preview jobs"),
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
        Job::PreviewSheetValues(source) => {
            tables::preview_sheet_values(&connection, source).map(Reply::Preview)
        }
        Job::ImportSheetValues { source, out } => {
            let imported = tables::import_sheet_values(&connection, source, out)?;
            share(out, &imported)?;
            Ok(Reply::Imported(imported))
        }
        Job::Page { .. }
        | Job::Query { .. }
        | Job::SqliteTest { .. }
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
