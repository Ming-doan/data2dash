//! A browser that does not read cannot make the memory of the server grow. This file holds one
//! test, because it counts the memory of the whole process, with server, runner and browser.
#![allow(unsafe_code)]

mod runner_support;
mod support;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Router, body::Body, extract::State, response::Response, routing::get};
use data2dash_protocol::{Bytes, CallError, Handlers, Incoming, Item};
use data2dash_server::{error::ApiError, state::AppState};
use futures_util::StreamExt;
use runner_support::{Flood, MINUTE, browser, connect, identity, known, start_on, test_runners};
use serde_json::json;
use sqlx::PgPool;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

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

/// Starts to measure and returns a function that tells by how much the memory grew at most.
fn growth() -> impl Fn() -> usize {
    let before = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(before, Ordering::Relaxed);
    move || PEAK_BYTES.load(Ordering::Relaxed) - before
}

const MIB: usize = 1024 * 1024;
const PIECE: usize = 100_000;
/// What the runner has to tell.
const TOTAL: usize = 400 * MIB;

/// Passes the data of the runner on to the browser, as a later feature does.
async fn download(
    State(state): State<AppState>,
    runner_id: uuid::Uuid,
) -> Result<Response, ApiError> {
    let call = state.runners.call(runner_id, Flood::default(), MINUTE);
    let stream = futures_util::stream::try_unfold(call.await?, async |call| {
        Ok::<_, CallError>(match call.next().await? {
            Some(Item::Data(data)) => Some((data, call)),
            Some(Item::Event(_)) | None => None,
        })
    });
    Ok(Response::new(Body::from_stream(stream)))
}

#[sqlx::test]
async fn memory_stays_small_when_a_browser_does_not_read(db: PgPool) {
    let sent = Arc::new(AtomicUsize::new(0));
    let counted = sent.clone();
    let handlers = Handlers::new().on(move |_: Flood, incoming: Incoming<Flood>| {
        let sent = counted.clone();
        async move {
            while sent.load(Ordering::Relaxed) < TOTAL {
                incoming.send(Bytes::from(vec![0; PIECE])).await?;
                sent.fetch_add(PIECE, Ordering::Relaxed);
            }
            Ok(())
        }
    });
    let identity = identity();
    let runner_id = identity.runner_id;
    let route = get(move |state| download(state, runner_id));
    let api = Router::new().route("/api/v1/download", route);
    let server = start_on(db, test_runners(), api).await;
    let _runner = connect(server.address, identity, handlers).await;
    known(&server.state, runner_id).await;

    // A browser asks for a lot of data and does not read it.
    let grown = growth();
    let mut slow = TcpStream::connect(server.address).await.unwrap();
    let request = "GET /api/v1/download HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    slow.write_all(request.as_bytes()).await.unwrap();
    sleep(Duration::from_secs(2)).await;
    let taken = sent.load(Ordering::Relaxed);
    println!(
        "slow download: {taken} bytes sent, memory grew by {}",
        grown()
    );
    assert!(taken > 0 && taken < 20 * MIB, "{taken} bytes were sent");
    assert!(grown() < 16 * MIB, "memory grew by {} bytes", grown());

    // It reads after all, and gets everything.
    let grown = growth();
    let mut buffer = vec![0; 256 * 1024];
    let mut received = 0;
    let reading = async {
        while let length @ 1.. = slow.read(&mut buffer).await.unwrap() {
            received += length;
        }
    };
    timeout(MINUTE, reading).await.unwrap();
    println!(
        "fast download: {received} bytes, memory grew by {}",
        grown()
    );
    assert!(received >= TOTAL);
    assert!(grown() < 16 * MIB, "memory grew by {} bytes", grown());

    // A browser with live updates does not read them.
    let mut browser = browser::open(&server, identity.account_id).await;
    let grown = growth();
    let event = json!({ "type": "test", "text": "x".repeat(4000) });
    for number in 0..100_000 {
        server.state.live.publish(identity.account_id, &event);
        if number % 10 == 0 {
            tokio::task::yield_now().await;
        }
    }
    println!("100000 unread events: memory grew by {}", grown());
    assert!(grown() < 8 * MIB, "memory grew by {} bytes", grown());
    let end = async { while let Some(Ok(_)) = browser.next().await {} };
    timeout(MINUTE, end)
        .await
        .expect("the slow browser is disconnected");
}
