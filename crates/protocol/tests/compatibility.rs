//! The form of the messages of each version. `messages/v1.jsonl` is what version 1 programs send.
//! It must stay readable as long as version 1 is supported, so never edit it. A new version adds
//! its own file.

use data2dash_protocol::{
    message::{Message, encode},
    version::Versions,
};
use serde_json::{Value, json};

const V1: &str = include_str!("messages/v1.jsonl");

fn write(message: &Message) -> String {
    match message {
        Message::Hello(message) => encode(message),
        Message::Auth(message) => encode(message),
        Message::Welcome(message) => encode(message),
        Message::Refused(message) => encode(message),
        Message::Open(message) => encode(message),
        Message::Event(message) => encode(message),
        Message::Done(message) => encode(message),
        Message::Failed(message) => encode(message),
        Message::Cancel(message) => encode(message),
        Message::Credit(message) => encode(message),
    }
}

#[test]
fn messages_of_version_1_are_read_and_written_unchanged() {
    let mut types = Vec::new();
    for line in V1.lines() {
        let message = Message::decode(line).unwrap().expect("the type is known");

        let written: Value = serde_json::from_str(&write(&message)).unwrap();

        assert_eq!(written, serde_json::from_str::<Value>(line).unwrap());
        types.push(message.type_name());
    }
    types.dedup();
    assert_eq!(
        types,
        [
            "hello", "auth", "welcome", "refused", "request", "event", "done", "failed", "cancel",
            "credit"
        ]
    );
}

#[test]
fn new_fields_in_every_message_are_ignored() {
    for line in V1.lines() {
        let mut newer: Value = serde_json::from_str(line).unwrap();
        newer["from_the_future"] = json!({ "nested": [1, { "type": "cancel" }] });

        let message = Message::decode(&newer.to_string()).unwrap().unwrap();

        let written: Value = serde_json::from_str(&write(&message)).unwrap();
        assert_eq!(written, serde_json::from_str::<Value>(line).unwrap());
    }
}

#[test]
fn an_unknown_type_is_not_an_error() {
    assert!(matches!(
        Message::decode(r#"{"type":"from_the_future"}"#),
        Ok(None)
    ));
}

#[test]
fn every_supported_version_has_a_file() {
    assert_eq!(Versions::SUPPORTED, Versions { min: 1, max: 1 });
}
