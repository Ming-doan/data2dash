//! Requests, their streams, and every way in which they end.

mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use data2dash_protocol::{
    Bytes, CallError, Failure, Handlers, Incoming, Item, SendError,
    limits::MAX_OPEN_REQUESTS,
    peer::{Ended, Stopped},
    transport::{CloseReason, Frame},
};
use support::{Count, Double, Flood, MINUTE, SECOND, Total, Wait, asking, double, pair, soon};
use tokio::{sync::mpsc, time::Instant};
use uuid::Uuid;

fn code<T: std::fmt::Debug>(result: Result<T, CallError>) -> String {
    match result {
        Err(CallError::Failed(failure)) => failure.code,
        other => panic!("{other:?} is not an error of the other side"),
    }
}

/// Reports when the handler starts and why it ends.
fn waiting(notices: mpsc::UnboundedSender<&'static str>) -> Handlers {
    struct Dropped(mpsc::UnboundedSender<&'static str>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            let _ = self.0.send("dropped");
        }
    }
    Handlers::new().on(move |_: Wait, incoming: Incoming<Wait>| {
        let notices = notices.clone();
        async move {
            let _dropped = Dropped(notices.clone());
            let _ = notices.send("started");
            incoming.stop().cancelled().await;
            let _ = notices.send("stopped");
            std::future::pending().await
        }
    })
}

#[tokio::test]
async fn events_and_data_arrive_in_order_before_the_answer() {
    let handlers = Handlers::new().on(async |request: Count, incoming: Incoming<Count>| {
        for number in 0..request.value {
            incoming.emit(&number).await?;
            incoming.send(Bytes::from(number.to_string())).await?;
        }
        Ok("counted".to_owned())
    });
    let sides = asking(handlers);

    let count = Count {
        value: 3000,
        ..Count::default()
    };
    let call = sides.left.call(count, MINUTE).await.unwrap();
    for number in 0..3000 {
        assert_eq!(call.next().await, Ok(Some(Item::Event(number))));
        let data = Bytes::from(number.to_string());
        assert_eq!(call.next().await, Ok(Some(Item::Data(data))));
    }

    assert_eq!(call.next().await, Ok(None));
    assert_eq!(call.answer().await, Ok("counted".to_owned()));
}

#[tokio::test]
async fn input_of_any_size_reaches_the_handler() {
    let handlers = Handlers::new().on(async |_: Total, incoming: Incoming<Total>| {
        let mut total = 0;
        while let Some(data) = incoming.receive().await? {
            total += data.len() as u64;
        }
        Ok(total)
    });
    let sides = asking(handlers);

    let call = sides.left.call(Total::default(), MINUTE).await.unwrap();
    for _ in 0..3 {
        call.send(Bytes::from(vec![7; 8_000_001])).await.unwrap();
    }
    call.end_input().await.unwrap();

    assert_eq!(call.answer().await, Ok(24_000_003));
}

#[tokio::test]
async fn input_after_its_end_is_refused_without_harm() {
    let handlers = Handlers::new().on(async |_: Total, incoming: Incoming<Total>| {
        let mut total = 0;
        while let Some(data) = incoming.receive().await? {
            total += data.len() as u64;
        }
        incoming.stop().cancelled().await;
        Ok(total)
    });
    let sides = asking(handlers.on(|request: Double, _| double(request)));
    let call = sides.left.call(Total::default(), MINUTE).await.unwrap();

    // The end waits for the data before it, also when both are sent at the same time.
    let data = Bytes::from(vec![0; 5_000_000]);
    let (sent, ended) = tokio::join!(call.send(data), call.end_input());
    assert_eq!((sent, ended), (Ok(()), Ok(())));
    assert_eq!(call.end_input().await, Err(SendError::Ended));
    let more = call.send(Bytes::from_static(b"more")).await;
    assert_eq!(more, Err(SendError::Ended));

    let other = sides.left.call(Double::default(), MINUTE).await.unwrap();
    assert_eq!(other.answer().await, Ok(0));
    assert!(!sides.right_ended.is_finished());
}

#[tokio::test]
async fn an_early_answer_ends_the_input() {
    let handlers = Handlers::new().on(async |_: Total, _| Ok(1));
    let sides = asking(handlers);
    let call = sides.left.call(Total::default(), MINUTE).await.unwrap();

    let endless = async {
        loop {
            if let Err(error) = call.send(Bytes::from_static(&[0; 4096])).await {
                return error;
            }
        }
    };

    assert_eq!(soon(endless).await, SendError::Ended);
    assert_eq!(call.answer().await, Ok(1));
}

#[tokio::test]
async fn both_sides_may_ask() {
    let handlers = || Arc::new(Handlers::new().on(|request: Double, _| double(request)));
    let sides = pair(handlers(), handlers());
    let ask = async |peer: &data2dash_protocol::Peer, value| {
        let request = Double { value, key: None };
        peer.call(request, MINUTE).await?.answer().await
    };

    assert_eq!(ask(&sides.left, 2).await, Ok(4));
    assert_eq!(ask(&sides.right, 3).await, Ok(6));
}

#[tokio::test]
async fn errors_of_the_other_side_have_a_code() {
    let handlers = Handlers::new()
        .on(async |_: Count, _| Err(Failure::new("too_hot", "for the log")))
        .on(async |_: Total, _| panic!("a bug in a handler"))
        .on(async |_: Double, _| Ok(1));
    let sides = asking(handlers);
    let peer = &sides.left;

    let own = peer.call(Count::default(), MINUTE).await.unwrap();
    assert_eq!(code(own.answer().await), "too_hot");
    let panics = peer.call(Total::default(), MINUTE).await.unwrap();
    assert_eq!(code(panics.answer().await), Failure::INTERNAL);
    let unknown = peer.call(Wait::default(), MINUTE).await.unwrap();
    assert_eq!(code(unknown.answer().await), Failure::UNKNOWN_KIND);

    let healthy = peer.call(Double::default(), MINUTE).await.unwrap();
    assert_eq!(healthy.answer().await, Ok(1));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_call_stops_the_work_of_the_other_side() {
    let (notices, mut noticed) = mpsc::unbounded_channel();
    let sides = asking(waiting(notices));
    let call = sides.left.call(Wait::default(), MINUTE).await.unwrap();
    assert_eq!(noticed.recv().await, Some("started"));

    let started = Instant::now();
    drop(call);

    assert_eq!(noticed.recv().await, Some("stopped"));
    assert_eq!(started.elapsed(), Duration::ZERO);
    // This handler does not end by itself, so it is dropped.
    assert_eq!(noticed.recv().await, Some("dropped"));
    assert_eq!(started.elapsed(), SECOND);
}

#[tokio::test]
async fn a_call_that_is_dropped_before_it_is_sent_is_never_sent() {
    let (peer, mut raw, _ended) = support::against_raw(Handlers::new());
    // Nobody reads, so the outbox fills up. The other requests take the room.
    let mut calls = Vec::new();
    let large = || Flood {
        value: 0,
        key: None,
    };
    let filling = peer.call(large(), MINUTE).await.unwrap();
    let filler = async { while filling.send(Bytes::from(vec![0; 500_000])).await.is_ok() {} };
    assert!(
        tokio::time::timeout(Duration::from_millis(100), filler)
            .await
            .is_err()
    );
    for _ in 0..2 {
        let call = peer.call(Wait::default(), MINUTE);
        calls.push(tokio::time::timeout(Duration::from_millis(50), call).await);
    }
    let sent = calls.iter().filter(|call| call.is_ok()).count();
    drop(calls);
    drop(filling);

    let mut opened = 0;
    let mut cancelled = 0;
    while let Ok(Some(frame)) =
        tokio::time::timeout(Duration::from_millis(200), raw.receiver.recv()).await
    {
        if let Frame::Text(text) = frame {
            let message: serde_json::Value = serde_json::from_str(&text).unwrap();
            opened += usize::from(message["type"] == "request");
            cancelled += usize::from(message["type"] == "cancel");
        }
    }
    assert_eq!(opened, 1 + sent);
    assert_eq!(cancelled, opened);
}

#[tokio::test(start_paused = true)]
async fn both_sides_hold_the_time_limit() {
    let (notices, mut noticed) = mpsc::unbounded_channel();
    let sides = asking(waiting(notices));
    let started = Instant::now();

    let call = sides.left.call(Wait::default(), 3 * SECOND).await.unwrap();
    assert_eq!(noticed.recv().await, Some("started"));

    assert_eq!(call.answer().await, Err(CallError::DeadlineExceeded));
    assert_eq!(noticed.recv().await, Some("stopped"));
    assert_eq!(started.elapsed(), 3 * SECOND);
}

#[tokio::test]
async fn the_number_of_open_requests_is_limited() {
    let (notices, mut noticed) = mpsc::unbounded_channel();
    let sides = asking(waiting(notices));
    let mut calls = Vec::new();
    for _ in 0..MAX_OPEN_REQUESTS {
        calls.push(sides.left.call(Wait::default(), MINUTE).await.unwrap());
        assert_eq!(noticed.recv().await, Some("started"));
    }

    let refused = sides.left.call(Wait::default(), MINUTE).await;
    assert_eq!(refused.err(), Some(CallError::Busy));

    // The place is free when the other side has really stopped.
    calls.pop();
    assert_eq!(noticed.recv().await, Some("stopped"));
    let refused = sides.left.call(Wait::default(), MINUTE).await;
    assert_eq!(refused.err(), Some(CallError::Busy));
    assert_eq!(noticed.recv().await, Some("dropped"));
    soon(async {
        while sides.left.call(Wait::default(), MINUTE).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_lost_connection_fails_requests_and_stops_their_work() {
    let (notices, mut noticed) = mpsc::unbounded_channel();
    let sides = asking(waiting(notices));
    let call = sides.left.call(Wait::default(), MINUTE).await.unwrap();
    assert_eq!(noticed.recv().await, Some("started"));

    sides.right_ended.abort();

    assert_eq!(soon(call.answer()).await, Err(CallError::Disconnected));
    assert_eq!(noticed.recv().await, Some("stopped"));
    let after = sides.left.call(Wait::default(), MINUTE).await;
    assert_eq!(after.err(), Some(CallError::Disconnected));
}

#[tokio::test]
async fn input_that_is_cut_off_does_not_look_complete() {
    let (results, mut result) = mpsc::unbounded_channel();
    let handlers = Handlers::new().on(move |_: Total, incoming: Incoming<Total>| {
        let results = results.clone();
        async move {
            while let Some(data) = incoming.receive().await.inspect_err(|stopped| {
                let _ = results.send(Err(*stopped));
            })? {
                let _ = results.send(Ok(data.len()));
            }
            Ok(0)
        }
    });
    let sides = asking(handlers);
    let call = sides.left.call(Total::default(), MINUTE).await.unwrap();
    call.send(Bytes::from_static(b"half")).await.unwrap();
    assert_eq!(result.recv().await, Some(Ok(4)));

    drop(call);

    assert_eq!(result.recv().await, Some(Err(Stopped)));
}

#[tokio::test]
async fn a_repeated_change_on_a_new_connection_happens_once() {
    let changes = Arc::new(AtomicU64::new(0));
    let counted = changes.clone();
    let handlers = Arc::new(Handlers::new().on(move |_: Double, _| {
        let change = counted.fetch_add(1, Ordering::Relaxed) + 1;
        async move { Ok(change) }
    }));
    let key = Some(Uuid::now_v7());

    for _ in 0..2 {
        let sides = pair(Arc::default(), handlers.clone());
        let request = Double { value: 0, key };
        let call = sides.left.call(request, MINUTE).await.unwrap();
        assert_eq!(call.answer().await, Ok(1));
    }

    assert_eq!(changes.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_closed_connection_tells_the_reason() {
    let sides = asking(Handlers::new());

    sides
        .left
        .close(CloseReason::new(CloseReason::REPLACED, "replaced"));

    let ended = soon(sides.left_ended).await.unwrap();
    assert!(matches!(ended, Ended::ByUs(reason) if reason.code == CloseReason::REPLACED));
    let ended = soon(sides.right_ended).await.unwrap();
    assert!(matches!(ended, Ended::ByPeer(reason) if reason.code == CloseReason::REPLACED));
}
