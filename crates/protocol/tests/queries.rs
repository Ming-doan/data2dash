mod support;

use std::{collections::BTreeMap, time::Duration};

use data2dash_protocol::{
    Bytes, Handlers, Incoming, Item, Request,
    queries::{
        CancelAnswer, CancelQuery, CutReason, DateRange, EndState, ParamValue, ParameterInfo,
        QueryColumn, QueryPlan, ReadRows, ResultHeader, RowsPage, RunEnd, RunError, RunEvent,
        RunOwner, RunParams, RunQuery,
    },
    sources::{CanonicalType, ErrorPosition},
};
use serde_json::json;
use support::asking;
use time::{Date, Month};
use uuid::Uuid;

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
    value: &T,
) {
    let json = serde_json::to_string(value).unwrap();
    let decoded: T = serde_json::from_str(&json).unwrap();
    assert_eq!(&decoded, value);
}

#[test]
fn fixed_json_examples_and_unknown_fields() {
    let run_id = Uuid::nil();
    let project_id = Uuid::from_u128(1);
    let user_id = Uuid::from_u128(2);
    let source_id = Uuid::from_u128(3);

    let run_query = RunQuery {
        run_id,
        project_id,
        owner: RunOwner::User { id: user_id },
        timeout_secs: 30,
        max_rows: 10_000,
        max_bytes: 10_485_760,
    };
    assert_eq!(RunQuery::KIND, "queries.run");
    assert_eq!(run_query.idempotency_key(), Some(run_id));
    assert_eq!(
        serde_json::to_value(&run_query).unwrap(),
        json!({
            "run_id": run_id,
            "project_id": project_id,
            "owner": { "type": "user", "id": user_id },
            "timeout_secs": 30,
            "max_rows": 10_000,
            "max_bytes": 10_485_760,
        })
    );
    round_trip(&run_query);
    round_trip(&RunOwner::System);
    assert_eq!(
        serde_json::to_value(RunOwner::System).unwrap(),
        json!({ "type": "system" })
    );

    let mut values = BTreeMap::new();
    values.insert("n".to_owned(), ParamValue::Null);
    values.insert("t".to_owned(), ParamValue::Text("hello".to_owned()));
    values.insert(
        "i".to_owned(),
        ParamValue::Integer("9223372036854775807".to_owned()),
    );
    values.insert("d".to_owned(), ParamValue::Decimal("1.50".to_owned()));
    values.insert("b".to_owned(), ParamValue::Boolean(true));
    values.insert("dt".to_owned(), ParamValue::Date("2026-01-31".to_owned()));
    values.insert(
        "ts".to_owned(),
        ParamValue::Timestamp("2026-01-31T06:05:00Z".to_owned()),
    );
    let params = RunParams {
        values,
        date_range: Some(DateRange {
            from: Date::from_calendar_date(2026, Month::January, 1).unwrap(),
            to: Date::from_calendar_date(2026, Month::January, 31).unwrap(),
        }),
    };
    let plan = QueryPlan::Source {
        source_id,
        kind: "postgres".to_owned(),
        config: json!({ "host": "db.example.com" }),
        sql: "SELECT :t".to_owned(),
        params,
    };
    assert_eq!(
        serde_json::to_value(&plan).unwrap(),
        json!({
            "type": "source",
            "source_id": source_id,
            "kind": "postgres",
            "config": { "host": "db.example.com" },
            "sql": "SELECT :t",
            "params": {
                "values": {
                    "b": { "type": "boolean", "value": true },
                    "d": { "type": "decimal", "value": "1.50" },
                    "dt": { "type": "date", "value": "2026-01-31" },
                    "i": { "type": "integer", "value": "9223372036854775807" },
                    "n": { "type": "null" },
                    "t": { "type": "text", "value": "hello" },
                    "ts": { "type": "timestamp", "value": "2026-01-31T06:05:00Z" }
                },
                "date_range": {
                    "from": "2026-01-01",
                    "to": "2026-01-31"
                }
            }
        })
    );
    round_trip(&plan);

    for (ev, expected) in [
        (
            RunEvent::Waiting { position: 2 },
            json!({ "type": "waiting", "position": 2 }),
        ),
        (RunEvent::Running, json!({ "type": "running" })),
        (
            RunEvent::Rows { ready: 42 },
            json!({ "type": "rows", "ready": 42 }),
        ),
    ] {
        assert_eq!(serde_json::to_value(ev).unwrap(), expected);
        round_trip(&ev);
    }

    let run_end = RunEnd {
        state: EndState::Failed,
        rows: 10,
        bytes: 512,
        elapsed_ms: 123,
        cut: Some(CutReason::Rows),
        parameters: vec![ParameterInfo {
            name: "t".to_owned(),
            kind: "text".to_owned(),
        }],
        error: Some(RunError {
            code: "syntax_error".to_owned(),
            message: "bad column".to_owned(),
            position: Some(ErrorPosition { line: 2, column: 5 }),
        }),
    };
    assert_eq!(
        serde_json::to_value(&run_end).unwrap(),
        json!({
            "state": "failed",
            "rows": 10,
            "bytes": 512,
            "elapsed_ms": 123,
            "cut": "rows",
            "parameters": [{ "name": "t", "kind": "text" }],
            "error": {
                "code": "syntax_error",
                "message": "bad column",
                "position": { "line": 2, "column": 5 }
            }
        })
    );
    round_trip(&run_end);
    round_trip(&EndState::Succeeded);
    round_trip(&EndState::Cancelled);
    round_trip(&CutReason::Bytes);

    let cancel = CancelQuery { project_id, run_id };
    assert_eq!(CancelQuery::KIND, "queries.cancel");
    assert_eq!(cancel.idempotency_key(), None);
    round_trip(&cancel);
    round_trip(&CancelAnswer { found: true });

    let read = ReadRows {
        project_id,
        run_id,
        offset: 0,
        limit: 100,
    };
    assert_eq!(ReadRows::KIND, "queries.read");
    assert_eq!(read.idempotency_key(), None);
    round_trip(&read);

    let page = RowsPage {
        count: 10,
        next_offset: Some(10),
        ready: 20,
        complete: false,
    };
    assert_eq!(
        serde_json::to_value(page).unwrap(),
        json!({
            "count": 10,
            "next_offset": 10,
            "ready": 20,
            "complete": false
        })
    );
    round_trip(&page);

    let header = ResultHeader {
        columns: vec![QueryColumn {
            name: "amount".to_owned(),
            data_type: "numeric".to_owned(),
            canonical_type: CanonicalType::Decimal,
            precision: Some(5),
            scale: Some(-2),
        }],
    };
    assert_eq!(
        serde_json::to_value(&header).unwrap(),
        json!({
            "columns": [{
                "name": "amount",
                "data_type": "numeric",
                "canonical_type": "decimal",
                "precision": 5,
                "scale": -2
            }]
        })
    );
    round_trip(&header);

    // Unknown optional fields from future versions are ignored cleanly.
    let future_plan: QueryPlan = serde_json::from_value(json!({
        "type": "source",
        "source_id": source_id,
        "kind": "postgres",
        "config": {},
        "sql": "SELECT 1",
        "future_field": { "nested": 1 }
    }))
    .unwrap();
    assert!(matches!(future_plan, QueryPlan::Source { .. }));

    let future_end: RunEnd = serde_json::from_value(json!({
        "state": "succeeded",
        "rows": 0,
        "bytes": 0,
        "elapsed_ms": 1,
        "future_metric": 99
    }))
    .unwrap();
    assert_eq!(future_end.state, EndState::Succeeded);
    assert!(future_end.parameters.is_empty());

    let future_page: RowsPage = serde_json::from_value(json!({
        "count": 0,
        "ready": 0,
        "complete": true,
        "future": true
    }))
    .unwrap();
    assert_eq!(future_page.next_offset, None);

    let future_col: QueryColumn = serde_json::from_value(json!({
        "name": "id",
        "data_type": "int8",
        "canonical_type": "int64",
        "future": "ignored"
    }))
    .unwrap();
    assert_eq!(future_col.precision, None);
    assert_eq!(future_col.scale, None);
}

#[test]
fn debug_of_values_and_sql_shows_nothing() {
    let sql_secret = "SELECT * FROM secret_table WHERE token = 'top-secret-sql'";
    let host_secret = "secret-host.internal.example.com";
    let text_secret = "SECRET-PARAM-TEXT";
    let int_secret = "9007199254740993";
    let dec_secret = "123456.789012";
    let date_secret = "2026-12-30";
    let ts_secret = "2026-12-30T11:22:33Z";

    let mut values = BTreeMap::new();
    values.insert("p_null".to_owned(), ParamValue::Null);
    values.insert(
        "p_text".to_owned(),
        ParamValue::Text(text_secret.to_owned()),
    );
    values.insert(
        "p_int".to_owned(),
        ParamValue::Integer(int_secret.to_owned()),
    );
    values.insert(
        "p_dec".to_owned(),
        ParamValue::Decimal(dec_secret.to_owned()),
    );
    values.insert("p_bool".to_owned(), ParamValue::Boolean(true));
    values.insert(
        "p_date".to_owned(),
        ParamValue::Date(date_secret.to_owned()),
    );
    values.insert(
        "p_ts".to_owned(),
        ParamValue::Timestamp(ts_secret.to_owned()),
    );

    let range = DateRange {
        from: Date::from_calendar_date(2026, Month::January, 15).unwrap(),
        to: Date::from_calendar_date(2026, Month::December, 30).unwrap(),
    };
    let params = RunParams {
        values: values.clone(),
        date_range: Some(range),
    };
    let plan = QueryPlan::Source {
        source_id: Uuid::now_v7(),
        kind: "postgres".to_owned(),
        config: json!({ "host": host_secret, "port": 5432 }),
        sql: sql_secret.to_owned(),
        params: params.clone(),
    };

    let plan_dbg = format!("{plan:?}");
    let params_dbg = format!("{params:?}");
    let range_dbg = format!("{range:?}");
    let val_dbg: String = values.values().map(|v| format!("{v:?}")).collect();

    for haystack in [&plan_dbg, &params_dbg, &range_dbg, &val_dbg] {
        for needle in [
            sql_secret,
            "secret_table",
            "top-secret-sql",
            host_secret,
            text_secret,
            int_secret,
            dec_secret,
            date_secret,
            ts_secret,
            "2026-01-15",
            "true",
        ] {
            assert!(
                !haystack.contains(needle),
                "Debug leaked {needle:?} in: {haystack}"
            );
        }
    }
    assert!(plan_dbg.contains("[REDACTED]"));
}

#[tokio::test]
async fn streams_query_plan_events_and_row_pages_over_protocol() {
    let handlers = Handlers::new()
        .on(async |req: RunQuery, incoming: Incoming<RunQuery>| {
            let mut plan_bytes = Vec::new();
            while let Some(chunk) = incoming.receive().await? {
                plan_bytes.extend_from_slice(&chunk);
            }
            let plan: QueryPlan = serde_json::from_slice(&plan_bytes).unwrap();
            assert!(matches!(plan, QueryPlan::Source { .. }));
            assert_eq!(req.timeout_secs, 30);

            incoming.emit(&RunEvent::Waiting { position: 1 }).await?;
            incoming.emit(&RunEvent::Running).await?;
            incoming.emit(&RunEvent::Rows { ready: 2 }).await?;
            Ok(RunEnd {
                state: EndState::Succeeded,
                rows: 2,
                bytes: 12,
                elapsed_ms: 4,
                cut: None,
                parameters: Vec::new(),
                error: None,
            })
        })
        .on(async |_req: CancelQuery, _| Ok(CancelAnswer { found: true }))
        .on(
            async |_req: ReadRows, incoming: Incoming<ReadRows>| {
                incoming
                    .send(Bytes::from_static(
                        b"{\"columns\":[{\"name\":\"n\",\"data_type\":\"int8\",\"canonical_type\":\"int64\"}]}\n[\"1\"]\n[\"2\"]\n",
                    ))
                    .await?;
                Ok(RowsPage {
                    count: 2,
                    next_offset: None,
                    ready: 2,
                    complete: true,
                })
            },
        );

    let sides = asking(handlers);
    let run_id = Uuid::now_v7();
    let project_id = Uuid::now_v7();

    let call = sides
        .left
        .call(
            RunQuery {
                run_id,
                project_id,
                owner: RunOwner::User { id: Uuid::now_v7() },
                timeout_secs: 30,
                max_rows: 10_000,
                max_bytes: 10_485_760,
            },
            Duration::from_secs(10),
        )
        .await
        .unwrap();

    let plan = QueryPlan::Source {
        source_id: Uuid::now_v7(),
        kind: "sqlite".to_owned(),
        config: json!({ "path": "demo.sqlite" }),
        sql: "SELECT 1".to_owned(),
        params: RunParams::default(),
    };
    call.send(Bytes::from(serde_json::to_vec(&plan).unwrap()))
        .await
        .unwrap();
    call.end_input().await.unwrap();

    assert_eq!(
        call.next().await.unwrap(),
        Some(Item::Event(RunEvent::Waiting { position: 1 }))
    );
    assert_eq!(
        call.next().await.unwrap(),
        Some(Item::Event(RunEvent::Running))
    );
    assert_eq!(
        call.next().await.unwrap(),
        Some(Item::Event(RunEvent::Rows { ready: 2 }))
    );
    assert_eq!(call.next().await.unwrap(), None);
    assert_eq!(call.answer().await.unwrap().state, EndState::Succeeded);

    let cancel_ans = sides
        .left
        .call(CancelQuery { project_id, run_id }, Duration::from_secs(5))
        .await
        .unwrap()
        .answer()
        .await
        .unwrap();
    assert!(cancel_ans.found);

    let read_call = sides
        .left
        .call(
            ReadRows {
                project_id,
                run_id,
                offset: 0,
                limit: 100,
            },
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let Some(Item::Data(chunk)) = read_call.next().await.unwrap() else {
        panic!("expected header + row data");
    };
    assert!(chunk.starts_with(b"{\"columns\":"));
    assert!(read_call.next().await.unwrap().is_none());
    let page = read_call.answer().await.unwrap();
    assert_eq!(page.count, 2);
    assert!(page.complete);
}
