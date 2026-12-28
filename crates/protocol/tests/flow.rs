//! Memory stays limited when one side is slow, hostile or gone.

mod support;

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use data2dash_protocol::{
    Bytes, CallError, Handlers, Incoming, Item,
    limits::{MAX_FRAME_BYTES, WINDOW_BYTES},
    peer::Ended,
    transport::Frame,
};
use support::{Double, Flood, MINUTE, Raw, SECOND, against_raw, asking, double, soon};
use tokio::time::{Instant, sleep, timeout};

const PIECE: usize = 100_000;

/// Sends for ever and counts what the protocol took.
fn flooding(sent: Arc<AtomicU64>) -> Handlers {
    Handlers::new().on(|request: Double, _| double(request)).on(
        move |_: Flood, incoming: Incoming<Flood>| {
            let sent = sent.clone();
            async move {
                loop {
                    incoming.send(Bytes::from(vec![0; PIECE])).await?;
                    sent.fetch_add(PIECE as u64, Ordering::Relaxed);
                }
            }
        },
    )
}

/// Waits until the count stands still.
async fn settled(count: &AtomicU64) -> u64 {
    loop {
        let before = count.load(Ordering::Relaxed);
        sleep(std::time::Duration::from_millis(100)).await;
        if before > 0 && count.load(Ordering::Relaxed) == before {
            return before;
        }
    }
}

#[tokio::test]
async fn a_sender_stops_when_nobody_reads_and_others_go_on() {
    let sent = Arc::new(AtomicU64::new(0));
    let sides = asking(flooding(sent.clone()));
    let flood = sides.left.call(Flood::default(), MINUTE).await.unwrap();

    let stuck_at = soon(settled(&sent)).await;
    assert!(
        stuck_at <= WINDOW_BYTES as u64,
        "{stuck_at} bytes were sent"
    );

    let other = Double {
        value: 4,
        key: None,
    };
    let other = sides.left.call(other, MINUTE).await.unwrap();
    assert_eq!(soon(other.answer()).await, Ok(8));

    // Reading lets it go on.
    for _ in 0..100 {
        assert!(matches!(soon(flood.next()).await, Ok(Some(Item::Data(_)))));
    }
    assert!(sent.load(Ordering::Relaxed) > stuck_at);
}

#[tokio::test]
async fn too_much_unread_data_ends_the_slowest_request() {
    let sent = Arc::new(AtomicU64::new(0));
    let sides = asking(flooding(sent.clone()));
    let mut floods = Vec::new();
    // Each may hold one window of 2 MiB, and the connection 16 MiB.
    for _ in 0..10 {
        floods.push(sides.left.call(Flood::default(), MINUTE).await.unwrap());
    }
    soon(settled(&sent)).await;

    let mut too_slow = 0;
    for flood in &floods {
        match soon(flood.next()).await {
            Err(CallError::TooSlow) => too_slow += 1,
            result => assert!(matches!(result, Ok(Some(_)))),
        }
    }
    assert!((1..=3).contains(&too_slow), "{too_slow} requests ended");

    let other = sides.left.call(Double::default(), MINUTE).await.unwrap();
    assert_eq!(soon(other.answer()).await, Ok(0));
}

#[tokio::test(start_paused = true)]
async fn a_side_that_does_not_read_loses_the_connection() {
    let (peer, raw, ended) = against_raw(Handlers::new());
    let call = peer.call(Flood::default(), 10 * MINUTE).await.unwrap();
    let sending = tokio::spawn(async move {
        let mut sent = 0;
        while call.send(Bytes::from(vec![0; PIECE])).await.is_ok() {
            sent += PIECE;
        }
        (sent, call.answer().await)
    });
    // It still says that it is there.
    let raw = Arc::new(raw);
    let alive = raw.clone();
    tokio::spawn(async move {
        while alive.sender.send(Frame::Ping).await.is_ok() {
            sleep(SECOND).await;
        }
    });

    let started = Instant::now();
    let ended = ended.await.unwrap();

    assert!(matches!(ended, Ended::NotReading), "{ended:?}");
    assert!(started.elapsed() <= MINUTE + SECOND);
    let (sent, answer) = sending.await.unwrap();
    assert!(sent <= WINDOW_BYTES, "{sent} bytes were taken");
    assert_eq!(answer, Err(CallError::Disconnected));
    drop(raw);
}

#[tokio::test(start_paused = true)]
async fn a_silent_side_is_noticed_after_60_seconds() {
    let (peer, mut raw, ended) = against_raw(Handlers::new());
    let started = Instant::now();
    let reading = async {
        let mut pings = Vec::new();
        while let Some(frame) = raw.receiver.recv().await {
            assert!(matches!(frame, Frame::Ping), "{frame:?}");
            pings.push(started.elapsed().as_secs());
        }
        pings
    };

    let pings = reading.await;

    assert_eq!(pings, [25, 50]);
    assert!(matches!(ended.await.unwrap(), Ended::Silent));
    assert_eq!(started.elapsed(), MINUTE);
    drop(peer);
}

#[tokio::test(start_paused = true)]
async fn any_message_counts_as_a_sign_of_life() {
    let (_peer, raw, ended) = against_raw(Handlers::new());
    let Raw {
        sender,
        mut receiver,
    } = raw;
    tokio::spawn(async move { while receiver.recv().await.is_some() {} });

    for _ in 0..5 {
        sleep(59 * SECOND).await;
        let news = r#"{"type":"news_from_the_future"}"#;
        sender.send(Frame::Text(news.into())).await.unwrap();
    }

    assert!(timeout(59 * SECOND, ended).await.is_err());
}

#[tokio::test]
async fn the_largest_frames_do_not_get_stuck() {
    // Another program may use the full size of a frame, while ours cuts data into smaller pieces.
    let handlers = Handlers::new().on(async |_: support::Total, incoming: Incoming<_>| {
        let mut total = 0;
        while let Some(data) = incoming.receive().await? {
            total += data.len() as u64;
        }
        Ok(total)
    });
    let (_peer, mut raw, _ended) = against_raw(handlers);
    let id = uuid::Uuid::now_v7();
    raw.send(format!(
        r#"{{"type":"request","id":"{id}","kind":"test.total","params":{{"value":0}},"timeout_ms":60000}}"#
    ))
    .await;
    let payload = MAX_FRAME_BYTES - 17;
    let frame = |kind: u8, bytes: usize| {
        let mut frame = vec![kind];
        frame.extend(id.as_bytes());
        frame.resize(17 + bytes, 0);
        frame
    };

    let mut credit = WINDOW_BYTES;
    for _ in 0..20 {
        while credit < payload {
            let message = soon(raw.receive()).await;
            assert_eq!(message["type"], "credit");
            credit += message["bytes"].as_u64().unwrap() as usize;
        }
        credit -= payload;
        raw.send_binary(frame(1, payload)).await;
    }
    raw.send_binary(frame(2, 0)).await;

    let answer = loop {
        let message = soon(raw.receive()).await;
        if message["type"] == "done" {
            break message["answer"].as_u64().unwrap();
        }
    };
    assert_eq!(answer, 20 * payload as u64);
}
