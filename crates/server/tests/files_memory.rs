//! A large upload does not make the memory of the server grow. This file holds one test, because
//! it counts the memory of the whole process, with server, runner and browser. The worker is a
//! process of its own.
#![allow(unsafe_code)]

mod file_support;
mod runner_support;
mod support;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

use axum::{body::Bytes, http::StatusCode};
use file_support::{PIECE, Setup, sha256};
use serde_json::json;
use sqlx::PgPool;

struct CountingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged. Only the sizes are counted.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the rules of `dealloc`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const MIB: usize = 1024 * 1024;
/// 200 MiB, the largest file.
const PIECES: usize = 25;
/// So that a piece ends with a line.
const LINE: usize = 64;

/// A piece of whole lines, the first of them `first`.
fn piece(first: &str) -> Bytes {
    let mut lines = String::with_capacity(PIECE);
    lines.push_str(first);
    let row = format!("{:<20},{:<30},{:<11}\n", 1234, "Nguyen Van A", "2026-03-05");
    assert_eq!((first.len(), row.len()), (LINE, LINE));
    while lines.len() < PIECE {
        lines.push_str(&row);
    }
    assert_eq!(lines.len(), PIECE);
    lines.into()
}

#[sqlx::test]
async fn a_200_mib_upload_is_converted_while_memory_stays_small(db: PgPool) {
    // Built before the runner starts: this keeps the thread busy, and its heartbeat would be late.
    let header = format!("{:<20},{:<30},{:<11}\n", "amount", "name", "day");
    let row = format!("{:<20},{:<30},{:<11}\n", 1, "a", "2026-01-01");
    let pieces = [piece(&header), piece(&row)];
    let checksums = [sha256(&pieces[0]), sha256(&pieces[1])];
    let setup = Setup::new(db).await;
    let file = setup.create_file("large.csv", PIECES * PIECE).await;
    let file_id = file["file_id"].as_str().unwrap().to_owned();

    let before = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(before, Ordering::Relaxed);
    let started = Instant::now();
    for index in 0..PIECES {
        let which = usize::from(index > 0);
        let (status, body) = setup
            .put_with(&file_id, index, pieces[which].clone(), &checksums[which])
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let uploaded = started.elapsed();
    let imported = setup.read(&file_id, "import", json!({})).await;
    let grown = PEAK_BYTES.load(Ordering::Relaxed) - before;
    println!(
        "200 MiB: uploaded in {uploaded:?}, converted after {:?}, memory grew by {grown} bytes",
        started.elapsed()
    );
    assert_eq!(imported["status"], "ready", "{imported}");
    assert!(grown < 50 * MIB, "memory grew by {grown} bytes");

    let source = setup.create_source("csv", &file_id).await;
    let rows = (PIECES * PIECE) / LINE - 1;
    assert_eq!(setup.table(source).await["row_estimate"], rows);
}
