//! A side that breaks the contract loses the connection. One that is only newer does not.

mod support;

use std::{sync::Arc, time::Duration};

use data2dash_protocol::{
    CallError, Handlers, Incoming,
    limits::{MAX_OPEN_REQUESTS, MAX_TEXT_BYTES, WINDOW_BYTES},
    message::Violation,
    peer::Ended,
    transport::Frame,
};
use support::{Double, MINUTE, Raw, Wait, against_raw, double, soon};
use tokio::{task::JoinHandle, time::Instant};
use uuid::Uuid;

fn handlers() -> Handlers {
    Handlers::new().on(|request: Double, _| double(request)).on(
        async |_: Wait, incoming: Incoming<Wait>| {
            incoming.stop().cancelled().await;
            Ok(())
        },
    )
}

fn request(id: Uuid, kind: &str) -> String {
    format!(
        r#"{{"type":"request","id":"{id}","kind":"{kind}","params":{{"value":1}},"timeout_ms":60000}}"#
    )
}

fn data(id: Uuid, bytes: usize) -> Vec<u8> {
    [&[1][..], id.as_bytes(), &vec![0; bytes]].concat()
}

async fn violation(ended: JoinHandle<Ended>) -> Violation {
    match soon(ended).await.expect("the engine does not panic") {
        Ended::Violation(violation) => violation,
        other => panic!("{other:?} is not a violation"),
    }
}

/// Proves that the connection still works.
async fn still_works(raw: &mut Raw) {
    let id = Uuid::now_v7();
    raw.send(request(id, "test.double")).await;
    loop {
        let message = soon(raw.receive()).await;
        if message["id"] == id.to_string() {
            assert_eq!(message["type"], "done");
            assert_eq!(message["answer"], 2);
            return;
        }
    }
}

#[tokio::test]
async fn malformed_text_ends_the_connection() {
    let id = Uuid::now_v7();
    let not_a_message = [
        String::new(),
        "{".into(),
        "null".into(),
        "[]".into(),
        "{}".into(),
        r#"{"type":7}"#.into(),
        "[".repeat(100_000),
        r#"{"type":"event","type":"done"}"#.into(),
    ];
    let wrong_form = [
        r#"{"type":"request"}"#.into(),
        r#"{"type":"cancel","id":"one"}"#.into(),
        format!(r#"{{"type":"credit","id":"{id}","bytes":-1}}"#),
        format!(r#"{{"type":"credit","id":"{id}","bytes":1e400}}"#),
        format!(r#"{{"type":"failed","id":"{id}","error":{{}}}}"#),
        request(id, "test.double").replace("60000", "99999999999999999999999999"),
    ];
    let wrong_place = [
        r#"{"type":"welcome","version":1}"#,
        r#"{"type":"auth","data":null}"#,
    ];

    for text in not_a_message {
        let (_peer, raw, ended) = against_raw(handlers());
        raw.send(text).await;
        assert_eq!(violation(ended).await, Violation::NotAMessage);
    }
    for text in wrong_form {
        let (_peer, raw, ended) = against_raw(handlers());
        raw.send(text).await;
        assert!(matches!(violation(ended).await, Violation::WrongForm(_)));
    }
    for text in wrong_place {
        let (_peer, raw, ended) = against_raw(handlers());
        raw.send(text).await;
        assert!(matches!(violation(ended).await, Violation::WrongPlace(_)));
    }
}

#[tokio::test]
async fn messages_over_the_limits_end_the_connection() {
    let (_peer, raw, ended) = against_raw(handlers());
    raw.send(" ".repeat(MAX_TEXT_BYTES + 1)).await;
    assert_eq!(violation(ended).await, Violation::TooLarge);

    let (_peer, raw, ended) = against_raw(handlers());
    raw.send_binary(vec![1; 16]).await;
    assert_eq!(violation(ended).await, Violation::ShortFrame);

    let (_peer, raw, ended) = against_raw(handlers());
    let id = Uuid::now_v7();
    raw.send(request(id, "test.wait")).await;
    raw.send_binary(data(id, WINDOW_BYTES / 2)).await;
    raw.send_binary(data(id, WINDOW_BYTES / 2)).await;
    raw.send_binary(data(id, 1)).await;
    assert_eq!(violation(ended).await, Violation::WindowExceeded);

    for bytes in [1, u64::MAX] {
        let (_peer, raw, ended) = against_raw(handlers());
        let id = Uuid::now_v7();
        raw.send(request(id, "test.wait")).await;
        raw.send(format!(
            r#"{{"type":"credit","id":"{id}","bytes":{bytes}}}"#
        ))
        .await;
        assert_eq!(violation(ended).await, Violation::TooMuchCredit);
    }

    let (_peer, raw, ended) = against_raw(handlers());
    for _ in 0..=MAX_OPEN_REQUESTS {
        raw.send(request(Uuid::now_v7(), "test.wait")).await;
    }
    assert_eq!(violation(ended).await, Violation::TooManyRequests);

    let (_peer, raw, ended) = against_raw(handlers());
    let id = Uuid::now_v7();
    raw.send(request(id, "test.wait")).await;
    raw.send(request(id, "test.wait")).await;
    assert_eq!(violation(ended).await, Violation::RepeatedId);
}

#[tokio::test]
async fn messages_from_a_newer_version_are_ignored() {
    let (peer, mut raw, ended) = against_raw(handlers());
    let id = Uuid::now_v7();

    raw.send(r#"{"type":"pause","for":"a while"}"#).await;
    raw.send_binary(vec![200, 1, 2, 3]).await;
    raw.send(request(id, "test.double").replace("\"kind\"", "\"color\":[1],\"kind\""))
        .await;
    let message = soon(raw.receive()).await;
    assert_eq!(message["type"], "done");

    raw.send(request(id, "future.kind")).await;
    let message = soon(raw.receive()).await;
    assert_eq!(message["error"]["code"], "unknown_kind");

    still_works(&mut raw).await;
    assert!(!ended.is_finished());
    drop(peer);
}

#[tokio::test]
async fn messages_for_finished_requests_are_ignored() {
    let (_peer, mut raw, _ended) = against_raw(handlers());
    let id = Uuid::now_v7();

    raw.send(format!(r#"{{"type":"cancel","id":"{id}"}}"#))
        .await;
    raw.send(format!(r#"{{"type":"credit","id":"{id}","bytes":5}}"#))
        .await;
    raw.send(format!(r#"{{"type":"event","id":"{id}","data":1}}"#))
        .await;
    raw.send(format!(r#"{{"type":"done","id":"{id}","answer":1}}"#))
        .await;
    raw.send_binary(data(id, 100)).await;

    still_works(&mut raw).await;
}

#[tokio::test]
async fn a_huge_time_limit_is_cut() {
    let (_peer, mut raw, ended) = against_raw(handlers());
    let text = request(Uuid::now_v7(), "test.wait").replace("60000", &u64::MAX.to_string());

    raw.send(text).await;

    still_works(&mut raw).await;
    assert!(!ended.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_side_that_never_stops_to_send_cannot_exceed_the_time_limit() {
    let (peer, mut raw, _ended) = against_raw(handlers());
    let call = peer.call(Wait::default(), MINUTE).await.unwrap();
    let id = raw.receive().await["id"].as_str().unwrap().parse().unwrap();
    let Raw {
        sender,
        mut receiver,
    } = raw;
    tokio::spawn(async move { while receiver.recv().await.is_some() {} });
    tokio::spawn(async move {
        loop {
            let frame = Frame::Binary(data(id, 10).into());
            if sender.send(frame).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });

    let started = Instant::now();
    let error = loop {
        // Something is always there to read.
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Err(error) = call.next().await {
            break error;
        }
    };

    assert_eq!(error, CallError::DeadlineExceeded);
    assert!(started.elapsed() <= MINUTE + Duration::from_secs(1));
}

/// Changes valid messages at random places. The engine may end the connection, but not panic.
#[tokio::test]
async fn random_changes_never_crash() {
    let id = Uuid::from_u128(7);
    let templates: Vec<Vec<u8>> = [
        request(id, "test.double"),
        request(id, "test.wait"),
        format!(r#"{{"type":"event","id":"{id}","data":{{"a":[1,2]}}}}"#),
        format!(r#"{{"type":"done","id":"{id}","answer":null}}"#),
        format!(r#"{{"type":"failed","id":"{id}","error":{{"code":"x","details":{{}}}}}}"#),
        format!(r#"{{"type":"credit","id":"{id}","bytes":1024}}"#),
        format!(r#"{{"type":"cancel","id":"{id}"}}"#),
    ]
    .into_iter()
    .map(String::into_bytes)
    .chain([data(id, 40)])
    .collect();
    let mut random = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |below: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % below as u64) as usize
    };
    let shared = Arc::new(handlers());

    let mut endings = 0;
    for _ in 0..500 {
        let sides = support::cable();
        let (transport, mut raw) = sides;
        let (peer, connection) =
            data2dash_protocol::Peer::new(transport, 1, shared.clone(), Default::default());
        let ended = tokio::spawn(connection.run());
        let call = peer.call(Wait::default(), MINUTE).await.unwrap();
        let drain = tokio::spawn(async move { while raw.receiver.recv().await.is_some() {} });
        for _ in 0..20 {
            let mut bytes = templates[next(templates.len())].clone();
            for _ in 0..next(4) {
                let place = next(bytes.len());
                match next(3) {
                    0 => bytes[place] = next(256) as u8,
                    1 => bytes.truncate(place.max(1)),
                    _ => bytes.insert(place, b"\"{}[],:09-"[next(10)]),
                }
            }
            let frame = match String::from_utf8(bytes) {
                Ok(text) if next(4) > 0 => Frame::Text(text),
                Ok(text) => Frame::Binary(text.into()),
                Err(bytes) => Frame::Binary(bytes.into_bytes().into()),
            };
            if raw.sender.send(frame).await.is_err() {
                break;
            }
        }
        drop(raw.sender);
        drop(call);
        let ended = soon(ended).await.expect("the engine does not panic");
        endings += usize::from(matches!(ended, Ended::Violation(_)));
        drop(peer);
        soon(drain).await.unwrap();
    }
    assert!(endings > 100, "only {endings} connections were broken");
}
