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
    sandbox,
};

/// Does one job. The process is locked already.
pub fn run(request: &JobRequest) -> Reply {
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
            };
            rows::query(&connection, tables, sql, params, limits).map(Reply::Rows)
        }
    }
}

/// The runner is another user and takes the files. The folders above keep everyone else out.
fn share(out: &Path, tables: &[ImportedTable]) -> Result<()> {
    for table in tables {
        fs::set_permissions(out.join(&table.file), fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}
