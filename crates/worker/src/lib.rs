//! The worker: one job on a file of a stranger, in a process of its own. It runs as the `sandbox`
//! user, locks itself before it opens the file, and then runs DuckDB with everything outside of
//! its job switched off.

mod detect;
mod engine;
mod error;
mod jobs;
mod limits;
mod read;
pub mod sandbox;
pub mod sqlite;
mod stream;

pub use jobs::{run, run_stream};
pub use limits::MAX_UNPACKED_BYTES;
