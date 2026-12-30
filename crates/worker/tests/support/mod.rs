//! Runs the built worker on one job, as the runner does, in a folder of its own.
#![allow(dead_code)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use data2dash_protocol::{
    files::{FileError, FileFormat, Preview, ReadOptions},
    worker::{
        self, ColumnInfo, ImportedTable, Job, JobRequest, Source, SqliteDiscovery, SqliteError,
        SqliteTestInfo, StreamEnd, StreamHeader, StreamMarker, TableFile,
    },
};
use serde_json::Value;
use uuid::Uuid;

/// The reply of a job, with the rows of a stream read back from its lines.
#[derive(Debug)]
pub enum Reply {
    Preview(Preview),
    Imported(Vec<ImportedTable>),
    Rows(Rows),
    File(FileError),
    Query(String),
    Unsupported(String),
    SqliteTest(SqliteTestInfo),
    SqliteDiscovered(SqliteDiscovery),
    SqliteRows(SqliteRows),
    SqliteError(SqliteError),
}

impl From<worker::Reply> for Reply {
    fn from(reply: worker::Reply) -> Self {
        match reply {
            worker::Reply::Preview(preview) => Self::Preview(preview),
            worker::Reply::Imported(tables) => Self::Imported(tables),
            worker::Reply::File(error) => Self::File(error),
            worker::Reply::Query(message) => Self::Query(message),
            worker::Reply::Unsupported(message) => Self::Unsupported(message),
            worker::Reply::SqliteTest(info) => Self::SqliteTest(info),
            worker::Reply::SqliteDiscovered(found) => Self::SqliteDiscovered(found),
            worker::Reply::SqliteError(error) => Self::SqliteError(error),
        }
    }
}

#[derive(Debug)]
pub struct Rows {
    pub columns: Vec<ColumnInfo>,
    /// Each value as text, so that no number loses precision.
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Debug, PartialEq)]
pub enum SqliteCell {
    Null,
    Int64(i64),
    Float64(f64),
    Text(String),
    Bytes(Vec<u8>),
}

#[derive(Debug)]
pub struct SqliteRows {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<SqliteCell>>,
    pub has_more: bool,
    pub row_estimate: Option<u64>,
}

pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!("d2d-worker-test-{}", Uuid::now_v7()));
        for name in ["data", "work/out", "work/tmp"] {
            fs::create_dir_all(path.join(name)).unwrap();
        }
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.0.join("data").join(name);
        fs::write(&path, content).unwrap();
        path
    }

    pub fn run(&self, job: Job) -> Reply {
        let is_sqlite = matches!(job, Job::SqlitePage { .. } | Job::SqliteQuery { .. });
        if job.is_streaming() {
            return collect_stream_reply(&self.output(job), is_sqlite);
        }
        serde_json::from_slice::<worker::Reply>(&self.output(job))
            .unwrap()
            .into()
    }

    /// One page of SQLite as the runner reads it: the job asks for one row more than the page, and
    /// the marker is that of the last row of the page, when there are more rows and a key.
    pub fn sqlite_page(&self, mut job: Job) -> (Reply, Option<String>) {
        let Job::SqlitePage { limit, .. } = &mut job else {
            panic!("not a page of SQLite");
        };
        let size = *limit as usize;
        *limit += 1;
        let output = self.output(job);
        let mut reply = collect_stream_reply(&output, true);
        let mut next = None;
        if let Reply::SqliteRows(page) = &mut reply
            && page.rows.len() > size
        {
            page.rows.truncate(size);
            page.has_more = true;
            next = output
                .split(|byte| *byte == b'\n')
                .filter_map(|line| serde_json::from_slice::<StreamMarker>(line).ok())
                .nth(size - 1)
                .map(|line| line.marker);
        }
        (reply, next)
    }

    fn output(&self, job: Job) -> Vec<u8> {
        let request = JobRequest {
            work: self.0.join("work"),
            memory_bytes: 512 * 1024 * 1024,
            job,
        };
        let mut worker = Command::new(env!("CARGO_BIN_EXE_data2dash-worker"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = serde_json::to_vec(&request).unwrap();
        worker.stdin.take().unwrap().write_all(&input).unwrap();
        let output = worker.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    pub fn preview(&self, source: Source) -> Preview {
        match self.run(Job::Preview(source)) {
            Reply::Preview(preview) => preview,
            other => panic!("no preview: {other:?}"),
        }
    }

    pub fn import(&self, source: Source) -> Vec<ImportedTable> {
        let out = self.0.join("work/out");
        match self.run(Job::Import { source, out }) {
            Reply::Imported(tables) => tables,
            other => panic!("no import: {other:?}"),
        }
    }

    /// The rows of an imported table, as text.
    pub fn rows(&self, table: &ImportedTable) -> Rows {
        let job = Job::Page {
            table: self.imported(table),
            offset: 0,
            limit: 100,
            sort: Vec::new(),
            short: false,
        };
        match self.run(job) {
            Reply::Rows(rows) => rows,
            other => panic!("no rows: {other:?}"),
        }
    }

    pub fn imported(&self, table: &ImportedTable) -> TableFile {
        TableFile {
            name: table.name.clone(),
            path: self.0.join("work/out").join(&table.file),
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn source(input: PathBuf, format: FileFormat) -> Source {
    Source {
        input,
        format,
        name: "upload".to_owned(),
        options: ReadOptions::default(),
        previous: Vec::new(),
    }
}

/// The values of one column.
pub fn column(rows: &Rows, name: &str) -> Vec<Option<String>> {
    let index = rows
        .columns
        .iter()
        .position(|column| column.name == name)
        .unwrap_or_else(|| panic!("no column {name}"));
    rows.rows.iter().map(|row| row[index].clone()).collect()
}

pub fn texts(values: &[&str]) -> Vec<Option<String>> {
    values
        .iter()
        .map(|value| Some((*value).to_owned()))
        .collect()
}

fn collect_stream_reply(bytes: &[u8], is_sqlite: bool) -> Reply {
    let text = std::str::from_utf8(bytes).expect("stream output must be utf-8");
    let mut lines = text.lines();
    let first = lines.next().expect("missing stream start line");
    if let Ok(end) = serde_json::from_str::<StreamEnd>(first) {
        return match end {
            StreamEnd::QueryError { message, .. } => Reply::Query(message),
            StreamEnd::FileError { error } => Reply::File(error),
            StreamEnd::SqliteError { error } => Reply::SqliteError(error),
            StreamEnd::Ok {} => panic!("unexpected ok without columns"),
        };
    }
    let header: StreamHeader = serde_json::from_str(first).expect("valid stream header");
    let mut duck_rows = Vec::new();
    let mut sqlite_rows = Vec::new();
    for line in lines {
        if line.starts_with('[') {
            let vals: Vec<Value> = serde_json::from_str(line).unwrap();
            if is_sqlite {
                let row = vals
                    .into_iter()
                    .zip(header.columns.iter())
                    .map(|(v, col)| match v {
                        Value::Null => SqliteCell::Null,
                        Value::Number(n) => n
                            .as_i64()
                            .map(SqliteCell::Int64)
                            .unwrap_or_else(|| SqliteCell::Float64(n.as_f64().unwrap())),
                        Value::String(s) => match col.canonical_type {
                            data2dash_protocol::sources::CanonicalType::Int64 => s
                                .parse::<i64>()
                                .map(SqliteCell::Int64)
                                .unwrap_or(SqliteCell::Text(s)),
                            data2dash_protocol::sources::CanonicalType::Binary => BASE64_STANDARD
                                .decode(&s)
                                .map(SqliteCell::Bytes)
                                .unwrap_or(SqliteCell::Text(s)),
                            _ => SqliteCell::Text(s),
                        },
                        other => panic!("unexpected sqlite stream value: {other:?}"),
                    })
                    .collect();
                sqlite_rows.push(row);
            } else {
                let row = vals
                    .into_iter()
                    .map(|v| match v {
                        Value::Null => None,
                        Value::String(s) => Some(s),
                        other => Some(other.to_string()),
                    })
                    .collect();
                duck_rows.push(row);
            }
        } else if serde_json::from_str::<StreamMarker>(line).is_err() {
            let end: StreamEnd = serde_json::from_str(line).unwrap();
            return match end {
                StreamEnd::Ok {} if is_sqlite => Reply::SqliteRows(SqliteRows {
                    columns: header.columns,
                    rows: sqlite_rows,
                    has_more: false,
                    row_estimate: header.row_estimate,
                }),
                StreamEnd::Ok {} => Reply::Rows(Rows {
                    columns: header.columns,
                    rows: duck_rows,
                }),
                StreamEnd::QueryError { message, .. } => Reply::Query(message),
                StreamEnd::FileError { error } => Reply::File(error),
                StreamEnd::SqliteError { error } => Reply::SqliteError(error),
            };
        }
    }
    panic!("missing stream end line")
}
