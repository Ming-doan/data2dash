use data2dash_protocol::{
    files::{FileError, FileErrorCode},
    sources::ErrorPosition,
    worker::QueryErrorKind,
};

/// Why a job failed.
#[derive(Debug)]
pub enum JobError {
    File(FileError),
    /// DuckDB refused a query of a user.
    Query {
        kind: QueryErrorKind,
        message: String,
        position: Option<ErrorPosition>,
    },
}

impl From<FileErrorCode> for JobError {
    fn from(code: FileErrorCode) -> Self {
        Self::File(code.into())
    }
}

/// An error of DuckDB while it reads a file. Its text can hold values, so it is not passed on.
impl From<duckdb::Error> for JobError {
    fn from(error: duckdb::Error) -> Self {
        let code = if error.to_string().contains("Out of Memory") {
            FileErrorCode::WorkerOutOfMemory
        } else {
            FileErrorCode::FileCorrupted
        };
        code.into()
    }
}

impl From<std::io::Error> for JobError {
    fn from(_: std::io::Error) -> Self {
        FileErrorCode::WorkerFailed.into()
    }
}

pub type Result<T> = std::result::Result<T, JobError>;
