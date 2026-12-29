mod support;

use std::time::Duration;

use data2dash_protocol::{
    Bytes, Handlers, Incoming, Item, Request,
    scripts::{
        RunScript, RunScriptAnswer, ScriptColumn, ScriptErrorCode, ScriptErrorDetail, ScriptEvent,
        ScriptLogEntry, ScriptLogLevel,
    },
    sources::{CanonicalType, ErrorPosition},
};
use serde_json::json;
use support::asking;
use uuid::Uuid;

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
    value: &T,
) {
    let json = serde_json::to_string(value).unwrap();
    let decoded: T = serde_json::from_str(&json).unwrap();
    assert_eq!(&decoded, value);
}

#[test]
fn run_script_messages_round_trip_and_default_approved_hosts() {
    assert_eq!(RunScript::KIND, "scripts.run");

    let minimal: RunScript = serde_json::from_value(json!({
        "project_id": Uuid::nil(),
        "code": "export default () => [];",
        "extra_future_field": true
    }))
    .unwrap();
    assert!(minimal.approved_hosts.is_empty());
    assert!(minimal.params.is_empty());
    assert_eq!(minimal.script_id, None);
    assert_eq!(minimal.idempotency_key(), None);

    let mut params = serde_json::Map::new();
    params.insert("limit".to_owned(), json!(10));
    let full = RunScript {
        project_id: Uuid::now_v7(),
        script_id: Some(Uuid::now_v7()),
        code: "export default async () => [{ ok: true }];".to_owned(),
        params,
        approved_hosts: vec!["api.example.com".to_owned()],
    };
    round_trip(&full);

    let event = ScriptEvent::Log(ScriptLogEntry {
        level: ScriptLogLevel::Warn,
        message: "rate limited".to_owned(),
        timestamp_ms: 42,
    });
    round_trip(&event);

    let answer = RunScriptAnswer {
        columns: vec![
            ScriptColumn {
                name: "id".to_owned(),
                canonical_type: CanonicalType::Int64,
                nullable: false,
            },
            ScriptColumn {
                name: "score".to_owned(),
                canonical_type: CanonicalType::Float64,
                nullable: true,
            },
        ],
        row_count: 2,
        result_bytes: 64,
        truncated: false,
        duration_ms: 15,
        fetch_count: 1,
        query_count: 1,
        logs_truncated: false,
    };
    round_trip(&answer);

    let detail = ScriptErrorDetail {
        code: ScriptErrorCode::SyntaxError,
        message: "unexpected token".to_owned(),
        position: Some(ErrorPosition {
            line: 3,
            column: 12,
        }),
    };
    round_trip(&detail);
    assert_eq!(
        ScriptErrorCode::HostNotApproved.as_str(),
        "host_not_approved"
    );
    assert_eq!(ScriptErrorCode::BlockedAddress.as_str(), "blocked_address");
}

#[tokio::test]
async fn streams_log_events_and_ndjson_rows_before_answer() {
    let handlers = Handlers::new().on(async |req: RunScript, incoming: Incoming<RunScript>| {
        assert_eq!(req.approved_hosts, vec!["example.com"]);
        incoming
            .emit(&ScriptEvent::Log(ScriptLogEntry {
                level: ScriptLogLevel::Info,
                message: "starting".to_owned(),
                timestamp_ms: 1,
            }))
            .await?;
        incoming
            .send(Bytes::from_static(b"{\"a\":1}\n{\"a\":2}\n"))
            .await?;
        Ok(RunScriptAnswer {
            columns: vec![ScriptColumn {
                name: "a".to_owned(),
                canonical_type: CanonicalType::Int64,
                nullable: false,
            }],
            row_count: 2,
            result_bytes: 16,
            truncated: false,
            duration_ms: 5,
            fetch_count: 0,
            query_count: 0,
            logs_truncated: false,
        })
    });
    let sides = asking(handlers);

    let req = RunScript {
        project_id: Uuid::now_v7(),
        script_id: None,
        code: "export default () => [{ a: 1 }, { a: 2 }];".to_owned(),
        params: serde_json::Map::new(),
        approved_hosts: vec!["example.com".to_owned()],
    };
    let call = sides.left.call(req, Duration::from_secs(10)).await.unwrap();

    let first = call.next().await.unwrap();
    assert!(matches!(first, Some(Item::Event(ScriptEvent::Log(_)))));
    let second = call.next().await.unwrap();
    assert_eq!(
        second,
        Some(Item::Data(Bytes::from_static(b"{\"a\":1}\n{\"a\":2}\n")))
    );
    assert_eq!(call.next().await.unwrap(), None);

    let answer = call.answer().await.unwrap();
    assert_eq!(answer.row_count, 2);
    assert!(!answer.truncated);
}
