//! Runs the built worker on one job, as the runner does, in a folder of its own.
#![allow(dead_code)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use data2dash_protocol::{
    files::{FileFormat, Preview, ReadOptions},
    worker::{ImportedTable, Job, JobRequest, Reply, Rows, Source, TableFile},
};
use uuid::Uuid;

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
        serde_json::from_slice(&output.stdout).unwrap()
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
