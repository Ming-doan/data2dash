//! The rate limiter gives memory back after a burst of addresses. This file holds one test,
//! because it counts the memory of the whole process.
#![allow(unsafe_code)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    net::Ipv4Addr,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    routing::get,
};
use data2dash_server::http::{client_ip::ClientIp, rate_limit};
use tower::ServiceExt;

struct CountingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged. Only the sizes are counted.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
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

#[tokio::test(start_paused = true)]
async fn memory_is_freed_after_a_burst_of_addresses() {
    const VISITORS: u32 = 100_000;
    let app: Router = Router::new()
        .route("/", get(async || {}))
        .layer(rate_limit::per_client(Duration::from_millis(1), 1));
    let before = LIVE_BYTES.load(Ordering::Relaxed);
    let grown = || LIVE_BYTES.load(Ordering::Relaxed).saturating_sub(before);

    for visitor in 0..VISITORS {
        let mut request = Request::get("/").body(Body::empty()).unwrap();
        let address = Ipv4Addr::from_bits(visitor).into();
        request.extensions_mut().insert(ClientIp(address));
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let peak = grown();
    // The limiter counts time on the real clock, the minute between sweeps on the paused one.
    std::thread::sleep(Duration::from_millis(50));
    tokio::time::sleep(Duration::from_secs(61)).await;
    let kept = grown();

    println!("{VISITORS} addresses took {peak} bytes, {kept} bytes are kept after the sweep");
    assert!(kept < peak / 10, "{kept} of {peak} bytes are kept");
}
