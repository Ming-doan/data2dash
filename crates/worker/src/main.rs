use std::{
    io::{self, Read, Write},
    process::ExitCode,
};

use data2dash_protocol::worker::JobRequest;
use data2dash_worker::{run, run_stream, sandbox};

/// A job holds settings and SQL, never the content of a file.
const MAX_JOB_BYTES: u64 = 8 * 1024 * 1024;

fn main() -> ExitCode {
    match work() {
        Ok(()) => ExitCode::SUCCESS,
        // Only our own words: an error of a library can hold values of the file.
        Err(message) => {
            eprintln!("data2dash-worker: {message}");
            ExitCode::FAILURE
        }
    }
}

fn work() -> Result<(), &'static str> {
    let mut text = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_JOB_BYTES)
        .read_to_end(&mut text)
        .map_err(|_| "cannot read the job")?;
    let request: JobRequest = serde_json::from_slice(&text).map_err(|_| "unknown job")?;
    // Before anything else starts, so that every thread of DuckDB is locked too.
    sandbox::lock(&request).map_err(|_| "cannot lock the process")?;
    let mut out = io::stdout().lock();
    if request.job.is_streaming() {
        return run_stream(&request, &mut out).or_else(|err| {
            if err.kind() == io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err("cannot write the reply")
            }
        });
    }
    let reply = run(&request);
    serde_json::to_writer(&mut out, &reply).map_err(|_| "cannot write the reply")?;
    out.flush().map_err(|_| "cannot write the reply")
}
