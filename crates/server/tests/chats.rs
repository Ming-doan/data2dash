mod runner_support;
mod support;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    http::{StatusCode, header},
};
use data2dash_protocol::{
    Bytes, Failure, Handlers, Incoming,
    agent_tools::{ArtifactKind, ChartKind, ChartSpec},
    agents::{DeleteSession, RunTurn, TurnDone, TurnEvent},
    files::PIECE_BYTES,
    queries::{QueryColumn, ReadRows, ResultHeader, RowsPage},
    sources::CanonicalType,
};
use data2dash_server::features::chats::fail_interrupted_turns;
use reqwest::Client as HttpClient;
use runner_support::{
    PATIENCE, TestRunner, TestServer,
    browser::{self, Browser},
    connect, known, start_on, test_runners,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;

struct ChatEnv {
    server: TestServer,
    http: HttpClient,
    owner_id: Uuid,
    cookie: String,
    runner_id: Uuid,
    project_id: Uuid,
}

impl ChatEnv {
    async fn new(db: PgPool) -> Self {
        let server = start_on(db.clone(), test_runners(), Router::new()).await;
        let owner_token = Uuid::now_v7().to_string();
        let owner_id = support::accounts::sign_in(&db, &owner_token).await;
        let cookie = if server.state.config.is_https() {
            support::accounts::cookie(&owner_token)
        } else {
            format!("d2d_session={owner_token}")
        };
        let runner_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO runners (
                 id, account_id, name, pairing_code_hash, pairing_expires_at, paired_at,
                 signing_key, sealing_key, sealing_key_signature
             )
             VALUES ($1, $2, 'Chat Runner', $3, now() + interval '1 hour', now(), $4, $5, $6)",
        )
        .bind(runner_id)
        .bind(owner_id)
        .bind(vec![1_u8; 32])
        .bind(vec![2_u8; 32])
        .bind(vec![3_u8; 32])
        .bind(vec![4_u8; 64])
        .execute(&db)
        .await
        .unwrap();

        let project_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO projects (id, owner_id, name, gradient_seed, runner_id) VALUES ($1, $2, 'Chat Project', 1, $3)",
        )
            .bind(project_id)
            .bind(owner_id)
            .bind(runner_id)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, 'owner')",
        )
        .bind(Uuid::now_v7())
        .bind(project_id)
        .bind(owner_id)
        .execute(&db)
        .await
        .unwrap();

        let source_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO sources (id, project_id, runner_id, name, kind)
             VALUES ($1, $2, $3, 'Orders DB', 'postgres')",
        )
        .bind(source_id)
        .bind(project_id)
        .bind(runner_id)
        .execute(&db)
        .await
        .unwrap();

        Self {
            server,
            http: HttpClient::new(),
            owner_id,
            cookie,
            runner_id,
            project_id,
        }
    }

    fn identity(&self) -> data2dash_server::features::runners::RunnerIdentity {
        data2dash_server::features::runners::RunnerIdentity {
            runner_id: self.runner_id,
            account_id: self.owner_id,
        }
    }

    async fn connect_runner(&self, handlers: Handlers) -> TestRunner {
        let runner = connect(self.server.address, self.identity(), handlers).await;
        known(&self.server.state, self.runner_id).await;
        runner
    }

    async fn open_browser(&self) -> Browser {
        browser::open(&self.server, self.owner_id).await
    }

    fn url(&self, suffix: &str) -> String {
        format!(
            "http://{}/api/v1/projects/{}{}",
            self.server.address, self.project_id, suffix
        )
    }

    async fn api(
        &self,
        method: reqwest::Method,
        suffix: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(method, self.url(suffix))
            .header(header::ORIGIN, &self.server.state.config.public_origin)
            .header(header::COOKIE, &self.cookie);
        if let Some(json) = body {
            req = req
                .header(header::CONTENT_TYPE, "application/json")
                .body(json.to_string());
        }
        let resp = req.send().await.unwrap();
        let status = StatusCode::from_u16(resp.status().as_u16()).unwrap();
        let text = resp.text().await.unwrap();
        let val = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        (status, val)
    }

    async fn create_chat(&self, title: Option<&str>) -> Value {
        let body = title
            .map(|t| json!({ "title": t }))
            .unwrap_or_else(|| json!({}));
        let (status, val) = self.api(reqwest::Method::POST, "/chats", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{val}");
        val
    }

    async fn wait_turn_status(&self, chat_id: Uuid, turn_id: Uuid, expected: &[&str]) -> Value {
        let path = format!("/chats/{chat_id}");
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let (status, detail) = self.api(reqwest::Method::GET, &path, None).await;
            assert_eq!(status, StatusCode::OK, "{detail}");
            if let Some(turn) = detail["turns"]
                .as_array()
                .and_then(|arr| arr.iter().find(|t| t["id"] == turn_id.to_string()))
                && let Some(s) = turn["status"].as_str()
                && expected.contains(&s)
            {
                return turn.clone();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for turn {turn_id} to reach {expected:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn table_spec(title: &str, cols: &[&str]) -> ChartSpec {
    ChartSpec {
        kind: ChartKind::Table,
        title: Some(title.to_owned()),
        columns: cols.iter().map(|s| (*s).to_owned()).collect(),
        x: None,
        y: Vec::new(),
        series: None,
        value: None,
        x_label: None,
        y_label: None,
        stacked: None,
        format: None,
    }
}

#[sqlx::test]
async fn chat_crud_auto_title_and_offline_read(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let handlers = Handlers::new().on(|_req: RunTurn, incoming: Incoming<RunTurn>| async move {
        incoming
            .emit(&TurnEvent::Started {
                model: Some("claude-sonnet".to_owned()),
            })
            .await?;
        incoming
            .emit(&TurnEvent::ToolStarted {
                call_id: "c1".to_owned(),
                tool: "run_query".to_owned(),
                input: Some(json!({ "sql": "SELECT 1 AS n" })),
            })
            .await?;
        incoming
            .emit(&TurnEvent::ToolFinished {
                call_id: "c1".to_owned(),
                ok: true,
            })
            .await?;
        incoming
            .emit(&TurnEvent::Text {
                block: 0,
                text: "Here is the answer.".to_owned(),
            })
            .await?;
        Ok::<_, Failure>(TurnDone::default())
    });
    let runner = env.connect_runner(handlers).await;

    let created = env.create_chat(None).await;
    let chat_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(created["title"], "");

    let (status, resp) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "  How   many orders   today?  " })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{resp}");
    assert_eq!(resp["title"], "How many orders today?");
    let turn_id: Uuid = resp["turn"]["id"].as_str().unwrap().parse().unwrap();

    let turn = env.wait_turn_status(chat_id, turn_id, &["succeeded"]).await;
    assert_eq!(turn["answer_text"], "Here is the answer.");
    assert_eq!(turn["steps"].as_array().unwrap().len(), 1);
    assert_eq!(turn["steps"][0]["tool"], "run_query");
    assert_eq!(turn["steps"][0]["sql"], "SELECT 1 AS n");
    assert_eq!(turn["steps"][0]["ok"], true);

    // Disconnect runner and verify chat remains readable offline.
    drop(runner);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (status, list) = env.api(reqwest::Method::GET, "/chats", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["title"], "How many orders today?");

    let (status, detail) = env
        .api(reqwest::Method::GET, &format!("/chats/{chat_id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["turns"][0]["answer_text"], "Here is the answer.");
}

#[sqlx::test]
async fn queueing_dequeue_and_cancel_running_turn(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let turn1_started = Arc::new(Notify::new());
    let turn1_cancelled = Arc::new(Notify::new());
    let call_count = Arc::new(AtomicUsize::new(0));

    let s1 = turn1_started.clone();
    let c1 = turn1_cancelled.clone();
    let cc = call_count.clone();
    let handlers = Handlers::new().on(move |req: RunTurn, incoming: Incoming<RunTurn>| {
        let s1 = s1.clone();
        let c1 = c1.clone();
        let cc = cc.clone();
        async move {
            let idx = cc.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                incoming.emit(&TurnEvent::Started { model: None }).await?;
                s1.notify_one();
                incoming.stop().cancelled().await;
                c1.notify_one();
                return Err(Failure::new(Failure::CANCELLED, "cancelled"));
            }
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: format!("Answered: {}", req.text),
                })
                .await?;
            Ok::<_, Failure>(TurnDone::default())
        }
    });
    let _runner = env.connect_runner(handlers).await;

    let chat = env.create_chat(Some("Queue test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "first" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(r1["turn"]["status"], "running");
    tokio::time::timeout(PATIENCE, turn1_started.notified())
        .await
        .unwrap();

    let (_, r2) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "second" })),
        )
        .await;
    let t2: Uuid = r2["turn"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(r2["turn"]["status"], "queued");

    let (_, r3) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "third" })),
        )
        .await;
    let t3: Uuid = r3["turn"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(r3["turn"]["status"], "queued");

    // Remove queued turn 2.
    let (del_status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/chats/{chat_id}/turns/{t2}"),
            None,
        )
        .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);

    // Cancel running turn 1; runner must stop and turn 3 must automatically run and finish.
    let (cancel_status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/chats/{chat_id}/turns/{t1}"),
            None,
        )
        .await;
    assert_eq!(cancel_status, StatusCode::NO_CONTENT);
    tokio::time::timeout(PATIENCE, turn1_cancelled.notified())
        .await
        .unwrap();

    let final_t1 = env.wait_turn_status(chat_id, t1, &["cancelled"]).await;
    assert_eq!(final_t1["status"], "cancelled");

    let final_t3 = env.wait_turn_status(chat_id, t3, &["succeeded"]).await;
    assert_eq!(final_t3["answer_text"], "Answered: third");

    // Dequeued turn 2 is gone.
    let (status, detail) = env
        .api(reqwest::Method::GET, &format!("/chats/{chat_id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = detail["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![t1.to_string(), t3.to_string()]);
}

#[sqlx::test]
async fn stream_coalescing_and_after_seq_replay_without_loss_or_duplication(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let release_second_half = Arc::new(Notify::new());
    let first_half_sent = Arc::new(Notify::new());

    let fhs = first_half_sent.clone();
    let rsh = release_second_half.clone();
    let handlers = Handlers::new().on(move |_req: RunTurn, incoming: Incoming<RunTurn>| {
        let fhs = fhs.clone();
        let rsh = rsh.clone();
        async move {
            incoming.emit(&TurnEvent::Started { model: None }).await?;
            // Rapid small deltas coalesce into one persisted/streamed Text event.
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: "Hello ".to_owned(),
                })
                .await?;
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: "world!".to_owned(),
                })
                .await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            fhs.notify_one();
            rsh.notified().await;
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: " More text.".to_owned(),
                })
                .await?;
            Ok::<_, Failure>(TurnDone::default())
        }
    });
    let _runner = env.connect_runner(handlers).await;
    let mut ws = env.open_browser().await;

    let chat = env.create_chat(Some("Stream test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    let (_, resp) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "stream please" })),
        )
        .await;
    let turn_id: Uuid = resp["turn"]["id"].as_str().unwrap().parse().unwrap();

    tokio::time::timeout(PATIENCE, first_half_sent.notified())
        .await
        .unwrap();

    // Simulate page reload in the middle of streaming: read HTTP state with `last_seq` + `answer_text`.
    let (status, mid_detail) = env
        .api(reqwest::Method::GET, &format!("/chats/{chat_id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let mid_turn = &mid_detail["turns"][0];
    assert_eq!(mid_turn["status"], "running");
    assert_eq!(mid_turn["answer_text"], "Hello world!");
    let mid_seq = mid_turn["last_seq"].as_i64().unwrap();
    assert!(mid_seq >= 2);

    // Let the rest of the answer finish while pretending WS missed the remaining events.
    release_second_half.notify_one();
    env.wait_turn_status(chat_id, turn_id, &["succeeded"]).await;

    // Replay missed events strictly after `mid_seq`.
    let (status, replay) = env
        .api(
            reqwest::Method::GET,
            &format!("/chats/{chat_id}/turns/{turn_id}/events?after_seq={mid_seq}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    let mut reconstructed = mid_turn["answer_text"].as_str().unwrap().to_owned();
    let replayed = replay["events"].as_array().unwrap();
    assert!(!replayed.is_empty());
    for ev in replayed {
        assert!(ev["seq"].as_i64().unwrap() > mid_seq);
        if ev["event"]["type"] == "text" {
            reconstructed.push_str(ev["event"]["text"].as_str().unwrap());
        }
    }
    assert_eq!(reconstructed, "Hello world! More text.");

    // Verify WS also received coalesced monotonic events ending in `finished`.
    let mut ws_seqs = Vec::new();
    let mut ws_text_events = 0;
    loop {
        let msg = browser::next_event(&mut ws).await;
        if msg["type"] == "chat_turn_event" && msg["turn_id"] == turn_id.to_string() {
            ws_seqs.push(msg["seq"].as_i64().unwrap());
            if msg["event"]["type"] == "text" {
                ws_text_events += 1;
            }
            if msg["event"]["type"] == "finished" {
                break;
            }
        }
    }
    assert_eq!(ws_text_events, 2, "two coalesced text events expected");
    assert!(ws_seqs.windows(2).all(|w| w[0] < w[1]));
}

#[sqlx::test]
async fn ask_user_ends_turn_and_answer_resumes_session(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let seen_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let sp = seen_prompts.clone();

    let handlers = Handlers::new().on(move |req: RunTurn, incoming: Incoming<RunTurn>| {
        let sp = sp.clone();
        async move {
            let count = {
                let mut guard = sp.lock().unwrap();
                guard.push(req.text.clone());
                guard.len()
            };
            if count == 1 {
                incoming
                    .emit(&TurnEvent::Text {
                        block: 0,
                        text: "Which region should I query?".to_owned(),
                    })
                    .await?;
                incoming
                    .emit(&TurnEvent::AskUser {
                        question: "Select region".to_owned(),
                        options: vec!["US".to_owned(), "EU".to_owned()],
                    })
                    .await?;
                return Ok::<_, Failure>(TurnDone::default());
            }
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: format!("Showing data for {}", req.text),
                })
                .await?;
            Ok::<_, Failure>(TurnDone::default())
        }
    });
    let _runner = env.connect_runner(handlers).await;

    let chat = env.create_chat(Some("Ask user test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "Show sales" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();

    let waiting = env.wait_turn_status(chat_id, t1, &["waiting_user"]).await;
    assert_eq!(waiting["ask_prompt"]["question"], "Select region");
    assert_eq!(waiting["ask_prompt"]["options"], json!(["US", "EU"]));

    // User sends the answer; waiting turn resolves to succeeded and Turn 2 resumes the chat.
    let (status, r2) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "EU" })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{r2}");
    let t2: Uuid = r2["turn"]["id"].as_str().unwrap().parse().unwrap();

    let final_t1 = env.wait_turn_status(chat_id, t1, &["succeeded"]).await;
    assert_eq!(final_t1["status"], "succeeded");
    let final_t2 = env.wait_turn_status(chat_id, t2, &["succeeded"]).await;
    assert_eq!(final_t2["answer_text"], "Showing data for EU");
    assert_eq!(
        *seen_prompts.lock().unwrap(),
        vec!["Show sales".to_owned(), "EU".to_owned()]
    );
}

#[sqlx::test]
async fn runner_disconnect_ends_turn_and_retry_succeeds(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let started = Arc::new(Notify::new());
    let s1 = started.clone();
    let handlers1 = Handlers::new().on(move |_req: RunTurn, incoming: Incoming<RunTurn>| {
        let s1 = s1.clone();
        async move {
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: "Partial ".to_owned(),
                })
                .await?;
            s1.notify_one();
            std::future::pending::<()>().await;
            Ok::<_, Failure>(TurnDone::default())
        }
    });
    let runner1 = env.connect_runner(handlers1).await;

    let chat = env.create_chat(Some("Disconnect test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "Compute totals" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    tokio::time::timeout(PATIENCE, started.notified())
        .await
        .unwrap();

    // Runner disconnects mid-turn.
    drop(runner1);
    let failed = env.wait_turn_status(chat_id, t1, &["failed"]).await;
    assert_eq!(failed["error_code"], "runner_offline");

    // Reconnect runner and retry the failed turn.
    let handlers2 = Handlers::new().on(|_req: RunTurn, incoming: Incoming<RunTurn>| async move {
        incoming
            .emit(&TurnEvent::Text {
                block: 0,
                text: "Recovered total: 99".to_owned(),
            })
            .await?;
        Ok::<_, Failure>(TurnDone::default())
    });
    let _runner2 = env.connect_runner(handlers2).await;

    let (status, retried) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/turns/{t1}/retry"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{retried}");
    assert_eq!(retried["status"], "running");

    let succeeded = env.wait_turn_status(chat_id, t1, &["succeeded"]).await;
    assert_eq!(succeeded["answer_text"], "Recovered total: 99");
    assert_eq!(succeeded["error_code"], Value::Null);
}

#[sqlx::test]
async fn results_over_limits_are_truncated_with_note(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let run_rows_id = Uuid::now_v7();
    let run_bytes_id = Uuid::now_v7();

    let handlers = Handlers::new()
        .on(
            move |_req: RunTurn, incoming: Incoming<RunTurn>| async move {
                incoming
                    .emit(&TurnEvent::Artifact {
                        kind: ArtifactKind::Table,
                        run_id: run_rows_id,
                        saved_query_id: None,
                        title: "Many rows".to_owned(),
                        spec: Box::new(table_spec("Many rows", &["n"])),
                    })
                    .await?;
                incoming
                    .emit(&TurnEvent::Artifact {
                        kind: ArtifactKind::Table,
                        run_id: run_bytes_id,
                        saved_query_id: None,
                        title: "Large rows".to_owned(),
                        spec: Box::new(table_spec("Large rows", &["payload"])),
                    })
                    .await?;
                Ok::<_, Failure>(TurnDone::default())
            },
        )
        .on(
            move |req: ReadRows, incoming: Incoming<ReadRows>| async move {
                if req.run_id == run_rows_id {
                    let total = 1_050_u64;
                    let col_name = "n";
                    let header = ResultHeader {
                        columns: vec![QueryColumn {
                            name: col_name.to_owned(),
                            data_type: "bigint".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            precision: None,
                            scale: None,
                        }],
                    };
                    let mut payload = serde_json::to_vec(&header).unwrap();
                    payload.push(b'\n');
                    let end = (req.offset + u64::from(req.limit)).min(total);
                    for idx in req.offset..end {
                        payload.extend_from_slice(format!("[{idx}]\n").as_bytes());
                    }
                    for chunk in payload.chunks(PIECE_BYTES as usize) {
                        incoming.send(Bytes::copy_from_slice(chunk)).await?;
                    }
                    let count = u32::try_from(end.saturating_sub(req.offset)).unwrap();
                    return Ok::<_, Failure>(RowsPage {
                        count,
                        next_offset: (end < total).then_some(end),
                        ready: total,
                        complete: end >= total,
                    });
                }

                // Large byte payload: 60 rows of ~20 KB each (> 1 MB total).
                let total = 60_u64;
                let header = ResultHeader {
                    columns: vec![QueryColumn {
                        name: "payload".to_owned(),
                        data_type: "text".to_owned(),
                        canonical_type: CanonicalType::Text,
                        precision: None,
                        scale: None,
                    }],
                };
                let mut payload = serde_json::to_vec(&header).unwrap();
                payload.push(b'\n');
                let big = "x".repeat(20_000);
                let end = (req.offset + u64::from(req.limit)).min(total);
                for _ in req.offset..end {
                    payload.extend_from_slice(format!("[\"{big}\"]\n").as_bytes());
                }
                for chunk in payload.chunks(PIECE_BYTES as usize) {
                    incoming.send(Bytes::copy_from_slice(chunk)).await?;
                }
                let count = u32::try_from(end.saturating_sub(req.offset)).unwrap();
                Ok::<_, Failure>(RowsPage {
                    count,
                    next_offset: (end < total).then_some(end),
                    ready: total,
                    complete: true,
                })
            },
        );

    let _runner = env.connect_runner(handlers).await;
    let mut ws = env.open_browser().await;

    let chat = env.create_chat(Some("Limits test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();
    let (_, resp) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "Load big tables" })),
        )
        .await;
    let turn_id: Uuid = resp["turn"]["id"].as_str().unwrap().parse().unwrap();

    let turn = env.wait_turn_status(chat_id, turn_id, &["succeeded"]).await;
    let results = turn["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);

    // Result 1: capped at 1,000 rows with truncated=true.
    assert_eq!(results[0]["title"], "Many rows");
    assert_eq!(results[0]["row_count"], 1000);
    assert_eq!(results[0]["rows"].as_array().unwrap().len(), 1000);
    assert_eq!(results[0]["truncated"], true);

    // Result 2: capped at <= 1 MB with truncated=true.
    assert_eq!(results[1]["title"], "Large rows");
    let rows2 = results[1]["rows"].as_array().unwrap();
    assert!(rows2.len() < 60 && !rows2.is_empty());
    assert_eq!(results[1]["truncated"], true);
    let encoded_bytes = serde_json::to_vec(&results[1]["rows"]).unwrap().len();
    assert!(encoded_bytes <= 1_048_576, "encoded bytes: {encoded_bytes}");

    // Dedicated result endpoint also returns the stored result.
    let res1_id = results[0]["id"].as_str().unwrap();
    let (status, fetched) = env
        .api(
            reqwest::Method::GET,
            &format!("/chats/{chat_id}/results/{res1_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["row_count"], 1000);

    // WS artifact events stay small (no rows array embedded).
    let mut artifact_events = 0;
    loop {
        let msg = browser::next_event(&mut ws).await;
        if msg["type"] == "chat_turn_event" && msg["turn_id"] == turn_id.to_string() {
            if msg["event"]["type"] == "artifact" {
                artifact_events += 1;
                assert!(msg["event"].get("rows").is_none());
                assert_eq!(msg["event"]["truncated"], true);
            }
            if msg["event"]["type"] == "finished" {
                break;
            }
        }
    }
    assert_eq!(artifact_events, 2);
}

#[sqlx::test]
async fn delete_chat_sends_delete_session_with_idempotency_key(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let deletes = Arc::new(Mutex::new(Vec::<(Uuid, Uuid)>::new()));
    let d1 = deletes.clone();

    let handlers = Handlers::new().on(move |req: DeleteSession, _| {
        let d1 = d1.clone();
        async move {
            d1.lock().unwrap().push((req.chat_id, req.idempotency_key));
            Ok::<_, Failure>(())
        }
    });
    let runner = env.connect_runner(handlers).await;

    let chat_online = env.create_chat(Some("Online delete")).await;
    let online_id: Uuid = chat_online["id"].as_str().unwrap().parse().unwrap();

    let (status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/chats/{online_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(deletes.lock().unwrap().len(), 1);
    assert_eq!(deletes.lock().unwrap()[0].0, online_id);

    let (status, _) = env
        .api(reqwest::Method::GET, &format!("/chats/{online_id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Now test deleting while runner is offline: pending deletion flushes on reconnect with its key.
    let chat_offline = env.create_chat(Some("Offline delete")).await;
    let offline_id: Uuid = chat_offline["id"].as_str().unwrap().parse().unwrap();
    drop(runner);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/chats/{offline_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (tx, mut rx) = mpsc::channel(4);
    let reconnect_handlers = Handlers::new().on(move |req: DeleteSession, _| {
        let tx = tx.clone();
        async move {
            let _ = tx.send((req.chat_id, req.idempotency_key)).await;
            Ok::<_, Failure>(())
        }
    });
    let _runner2 = env.connect_runner(reconnect_handlers).await;
    let (flushed_chat, flushed_key) = tokio::time::timeout(PATIENCE, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(flushed_chat, offline_id);
    assert_ne!(flushed_key, deletes.lock().unwrap()[0].1);
}

#[sqlx::test]
async fn agent_session_lost_retries_once_with_prior_summary(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let seen_clone = seen.clone();

    let handlers = Handlers::new().on(move |req: RunTurn, incoming: Incoming<RunTurn>| {
        let seen_clone = seen_clone.clone();
        async move {
            let summary = req.context.as_ref().and_then(|c| c.prior_summary.clone());
            let attempt = {
                let mut guard = seen_clone.lock().unwrap();
                guard.push((req.text.clone(), summary));
                guard.len()
            };
            if attempt == 1 {
                incoming
                    .emit(&TurnEvent::Text {
                        block: 0,
                        text: "There are 42 orders.".to_owned(),
                    })
                    .await?;
                return Ok::<_, Failure>(TurnDone::default());
            }
            if attempt == 2 {
                return Err(Failure::new("agent_session_lost", "session missing"));
            }
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: "Recovered with summary.".to_owned(),
                })
                .await?;
            Ok::<_, Failure>(TurnDone::default())
        }
    });
    let _runner = env.connect_runner(handlers).await;

    let chat = env.create_chat(Some("Recovery test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "How many orders?" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    env.wait_turn_status(chat_id, t1, &["succeeded"]).await;

    let (_, r2) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "And revenue?" })),
        )
        .await;
    let t2: Uuid = r2["turn"]["id"].as_str().unwrap().parse().unwrap();
    let final_t2 = env.wait_turn_status(chat_id, t2, &["succeeded"]).await;
    assert_eq!(final_t2["answer_text"], "Recovered with summary.");

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[1].1.is_none());
    let retried_summary = calls[2].1.as_deref().unwrap();
    assert!(retried_summary.contains("How many orders?"));
    assert!(retried_summary.contains("There are 42 orders."));
}

#[sqlx::test]
async fn fail_interrupted_turns_preserves_waiting_user(db: PgPool) {
    let user_id = support::accounts::sign_in(&db, "restart-token").await;
    let project_id = Uuid::now_v7();
    let dashboard_id = Uuid::now_v7();
    let chat_id = Uuid::now_v7();

    sqlx::query(
        "INSERT INTO projects (id, owner_id, name, gradient_seed) VALUES ($1, $2, 'Restart Project', 1)",
    )
        .bind(project_id)
        .bind(user_id)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO dashboards (id, project_id, title) VALUES ($1, $2, 'D')")
        .bind(dashboard_id)
        .bind(project_id)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO chats (id, project_id, dashboard_id) VALUES ($1, $2, $3)")
        .bind(chat_id)
        .bind(project_id)
        .bind(dashboard_id)
        .execute(&db)
        .await
        .unwrap();

    let t_running = Uuid::now_v7();
    let t_queued = Uuid::now_v7();
    let t_waiting = Uuid::now_v7();

    for (id, status, pos) in [
        (t_running, "running", 0),
        (t_queued, "queued", 1),
        (t_waiting, "waiting_user", 2),
    ] {
        sqlx::query(
            "INSERT INTO chat_turns (id, chat_id, user_id, status, prompt, position)
             VALUES ($1, $2, $3, $4, 'hi', $5)",
        )
        .bind(id)
        .bind(chat_id)
        .bind(user_id)
        .bind(status)
        .bind(pos)
        .execute(&db)
        .await
        .unwrap();
    }

    fail_interrupted_turns(&db).await.unwrap();

    let statuses: Vec<(Uuid, String, Option<String>, i32)> = sqlx::query_as(
        "SELECT id, status, error_code, last_seq FROM chat_turns WHERE chat_id = $1 ORDER BY position",
    )
    .bind(chat_id)
    .fetch_all(&db)
    .await
    .unwrap();

    assert_eq!(
        statuses[0],
        (
            t_running,
            "failed".to_owned(),
            Some("server_restarted".to_owned()),
            1
        )
    );
    assert_eq!(
        statuses[1],
        (
            t_queued,
            "failed".to_owned(),
            Some("server_restarted".to_owned()),
            1
        )
    );
    assert_eq!(statuses[2], (t_waiting, "waiting_user".to_owned(), None, 0));
}

#[sqlx::test]
async fn waiting_user_can_be_cancelled_and_invalid_requests_rejected(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let handlers = Handlers::new().on(|_req: RunTurn, incoming: Incoming<RunTurn>| async move {
        incoming
            .emit(&TurnEvent::AskUser {
                question: "Pick one".to_owned(),
                options: vec!["A".to_owned(), "B".to_owned()],
            })
            .await?;
        Ok::<_, Failure>(TurnDone::default())
    });
    let _runner = env.connect_runner(handlers).await;

    let chat = env.create_chat(Some("Validation test")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    // Empty and oversized prompts are rejected.
    let (s, _) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "   " })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let big = "a".repeat(65_537);
    let (s, body) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": big })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "chat_message_too_large");

    // Start a turn that enters waiting_user, then cancel it.
    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/messages"),
            Some(json!({ "text": "Need input" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    env.wait_turn_status(chat_id, t1, &["waiting_user"]).await;

    let (del_status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/chats/{chat_id}/turns/{t1}"),
            None,
        )
        .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);
    let cancelled = env.wait_turn_status(chat_id, t1, &["cancelled"]).await;
    assert_eq!(cancelled["status"], "cancelled");

    // Negative after_seq is rejected.
    let (s, _) = env
        .api(
            reqwest::Method::GET,
            &format!("/chats/{chat_id}/turns/{t1}/events?after_seq=-1"),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn delete_chat_cannot_cancel_foreign_project_turn(db: PgPool) {
    let env = ChatEnv::new(db.clone()).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let s1 = started.clone();
    let r1 = release.clone();
    let handlers = Handlers::new().on(move |_req: RunTurn, incoming: Incoming<RunTurn>| {
        let s1 = s1.clone();
        let r1 = r1.clone();
        async move {
            incoming.emit(&TurnEvent::Started { model: None }).await?;
            s1.notify_one();
            tokio::select! {
                () = r1.notified() => {
                    incoming
                        .emit(&TurnEvent::Text {
                            block: 0,
                            text: "Still completed.".to_owned(),
                        })
                        .await?;
                    Ok::<_, Failure>(TurnDone::default())
                }
                () = incoming.stop().cancelled() => {
                    Err(Failure::new(Failure::CANCELLED, "cancelled"))
                }
            }
        }
    });
    let _runner = env.connect_runner(handlers).await;

    let chat_a = env.create_chat(Some("Victim chat")).await;
    let chat_a_id: Uuid = chat_a["id"].as_str().unwrap().parse().unwrap();

    let (_, msg) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_a_id}/messages"),
            Some(json!({ "text": "Run protected turn" })),
        )
        .await;
    let turn_id: Uuid = msg["turn"]["id"].as_str().unwrap().parse().unwrap();
    tokio::time::timeout(PATIENCE, started.notified())
        .await
        .unwrap();

    // Attacker owns a separate project B and calls DELETE /projects/{B}/chats/{chat_a_id}.
    let attacker_token = Uuid::now_v7().to_string();
    let attacker_id = support::accounts::sign_in(&db, &attacker_token).await;
    let attacker_cookie = if env.server.state.config.is_https() {
        support::accounts::cookie(&attacker_token)
    } else {
        format!("d2d_session={attacker_token}")
    };
    let project_b = Uuid::now_v7();
    sqlx::query("INSERT INTO projects (id, owner_id, name, gradient_seed) VALUES ($1, $2, 'Attacker Project', 1)")
        .bind(project_b)
        .bind(attacker_id)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, 'owner')",
    )
    .bind(Uuid::now_v7())
    .bind(project_b)
    .bind(attacker_id)
    .execute(&db)
    .await
    .unwrap();

    let resp = env
        .http
        .delete(format!(
            "http://{}/api/v1/projects/{project_b}/chats/{chat_a_id}",
            env.server.address
        ))
        .header(header::ORIGIN, &env.server.state.config.public_origin)
        .header(header::COOKIE, &attacker_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);

    // Give cancellation a moment to propagate if vulnerable, then release the runner turn.
    tokio::time::sleep(Duration::from_millis(50)).await;
    release.notify_one();

    let final_turn = env
        .wait_turn_status(chat_a_id, turn_id, &["succeeded", "cancelled", "failed"])
        .await;
    assert_eq!(final_turn["status"], "succeeded", "{final_turn}");
}

#[sqlx::test]
async fn non_advancing_and_hung_artifact_read_is_bounded_and_cancellable(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let run_loop_id = Uuid::now_v7();
    let run_hang_id = Uuid::now_v7();
    let hang_started = Arc::new(Notify::new());
    let hang_notify = hang_started.clone();

    let handlers = Handlers::new()
        .on(
            move |req: RunTurn, incoming: Incoming<RunTurn>| async move {
                if req.text == "loop" {
                    incoming
                        .emit(&TurnEvent::Artifact {
                            kind: ArtifactKind::Table,
                            run_id: run_loop_id,
                            saved_query_id: None,
                            title: "Looping".to_owned(),
                            spec: Box::new(table_spec("Looping", &["n"])),
                        })
                        .await?;
                    return Ok::<_, Failure>(TurnDone::default());
                }
                incoming
                    .emit(&TurnEvent::Artifact {
                        kind: ArtifactKind::Table,
                        run_id: run_hang_id,
                        saved_query_id: None,
                        title: "Hanging".to_owned(),
                        spec: Box::new(table_spec("Hanging", &["n"])),
                    })
                    .await?;
                incoming.stop().cancelled().await;
                Err(Failure::new(Failure::CANCELLED, "cancelled"))
            },
        )
        .on(move |req: ReadRows, incoming: Incoming<ReadRows>| {
            let hang_notify = hang_notify.clone();
            async move {
                if req.run_id == run_loop_id {
                    let header = ResultHeader {
                        columns: vec![QueryColumn {
                            name: "n".to_owned(),
                            data_type: "bigint".to_owned(),
                            canonical_type: CanonicalType::Int64,
                            precision: None,
                            scale: None,
                        }],
                    };
                    let mut payload = serde_json::to_vec(&header).unwrap();
                    payload.push(b'\n');
                    incoming.send(Bytes::from(payload)).await?;
                    // Non-advancing offset=0 with empty rows and complete=false.
                    return Ok::<_, Failure>(RowsPage {
                        count: 0,
                        next_offset: Some(0),
                        ready: 10,
                        complete: false,
                    });
                }
                hang_notify.notify_one();
                std::future::pending::<()>().await;
                #[allow(unreachable_code)]
                Ok::<_, Failure>(RowsPage {
                    count: 0,
                    next_offset: None,
                    ready: 0,
                    complete: true,
                })
            }
        });
    let _runner = env.connect_runner(handlers).await;

    // 1. Non-advancing ReadRows must terminate quickly rather than looping forever.
    let chat1 = env.create_chat(Some("Non-advancing")).await;
    let chat1_id: Uuid = chat1["id"].as_str().unwrap().parse().unwrap();
    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat1_id}/messages"),
            Some(json!({ "text": "loop" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    let loop_turn = tokio::time::timeout(
        Duration::from_secs(3),
        env.wait_turn_status(chat1_id, t1, &["succeeded", "failed"]),
    )
    .await
    .expect("non-advancing ReadRows must not hang");
    assert_eq!(loop_turn["status"], "succeeded");
    assert_eq!(loop_turn["results"][0]["truncated"], true);

    // 2. Hung ReadRows must cancel immediately when DELETE .../turns/{turn_id} is called.
    let chat2 = env.create_chat(Some("Hung read")).await;
    let chat2_id: Uuid = chat2["id"].as_str().unwrap().parse().unwrap();
    let (_, r2) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat2_id}/messages"),
            Some(json!({ "text": "hang" })),
        )
        .await;
    let t2: Uuid = r2["turn"]["id"].as_str().unwrap().parse().unwrap();
    tokio::time::timeout(PATIENCE, hang_started.notified())
        .await
        .unwrap();

    let (del_status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/chats/{chat2_id}/turns/{t2}"),
            None,
        )
        .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);

    let cancelled = tokio::time::timeout(
        Duration::from_secs(3),
        env.wait_turn_status(chat2_id, t2, &["cancelled"]),
    )
    .await
    .expect("cancelling during hung ReadRows must succeed quickly");
    assert_eq!(cancelled["status"], "cancelled");
}

#[sqlx::test]
async fn runaway_runner_events_text_and_oversized_metadata_are_bounded(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let run_wide_cols_id = Uuid::now_v7();

    let handlers = Handlers::new()
        .on(
            move |req: RunTurn, incoming: Incoming<RunTurn>| async move {
                if req.text == "runaway_text" {
                    // Stream > 300 KiB of text in 16 KiB chunks.
                    let chunk = "a".repeat(16 * 1024);
                    for _ in 0..20 {
                        if incoming
                            .emit(&TurnEvent::Text {
                                block: 0,
                                text: chunk.clone(),
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    return Ok::<_, Failure>(TurnDone::default());
                }

                if req.text == "oversized_fields" {
                    // Huge tool input (> 32 KiB) and huge AskUser question/options must be bounded
                    // below the 1 MiB /ws/app frame limit.
                    let huge_input = json!({ "blob": "x".repeat(100_000) });
                    incoming
                        .emit(&TurnEvent::ToolStarted {
                            call_id: "c_big".to_owned(),
                            tool: "run_query".to_owned(),
                            input: Some(huge_input),
                        })
                        .await?;
                    incoming
                        .emit(&TurnEvent::ToolFinished {
                            call_id: "c_big".to_owned(),
                            ok: true,
                        })
                        .await?;
                    incoming
                        .emit(&TurnEvent::Artifact {
                            kind: ArtifactKind::Table,
                            run_id: run_wide_cols_id,
                            saved_query_id: None,
                            title: "Wide".to_owned(),
                            spec: Box::new(table_spec("Wide", &["c0"])),
                        })
                        .await?;
                    incoming
                        .emit(&TurnEvent::AskUser {
                            question: "q".repeat(10_000),
                            options: (0..50)
                                .map(|i| format!("opt_{i}_{}", "z".repeat(500)))
                                .collect(),
                        })
                        .await?;
                    return Ok::<_, Failure>(TurnDone::default());
                }

                Ok::<_, Failure>(TurnDone::default())
            },
        )
        .on(
            move |req: ReadRows, incoming: Incoming<ReadRows>| async move {
                assert_eq!(req.run_id, run_wide_cols_id);
                // ~120 KiB of column metadata + 50 rows of ~20 KiB each (~1 MiB total).
                let columns: Vec<QueryColumn> = (0..500)
                    .map(|i| QueryColumn {
                        name: format!("col_{i:03}_{}", "k".repeat(160)),
                        data_type: "text".to_owned(),
                        canonical_type: CanonicalType::Text,
                        precision: None,
                        scale: None,
                    })
                    .collect();
                let header = ResultHeader { columns };
                let mut payload = serde_json::to_vec(&header).unwrap();
                payload.push(b'\n');
                let cell = "v".repeat(20_000);
                for _ in 0..50 {
                    payload.extend_from_slice(format!("[\"{cell}\"]\n").as_bytes());
                }
                for chunk in payload.chunks(PIECE_BYTES as usize) {
                    incoming.send(Bytes::copy_from_slice(chunk)).await?;
                }
                Ok::<_, Failure>(RowsPage {
                    count: 50,
                    next_offset: None,
                    ready: 50,
                    complete: true,
                })
            },
        );

    let _runner = env.connect_runner(handlers).await;
    let mut ws = env.open_browser().await;

    // 1. Runaway text stops cleanly at or below 256 KiB.
    let chat1 = env.create_chat(Some("Runaway")).await;
    let chat1_id: Uuid = chat1["id"].as_str().unwrap().parse().unwrap();
    let (_, r1) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat1_id}/messages"),
            Some(json!({ "text": "runaway_text" })),
        )
        .await;
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    let turn1 = env
        .wait_turn_status(chat1_id, t1, &["succeeded", "failed"])
        .await;
    assert_eq!(turn1["status"], "failed");
    assert!(turn1["answer_text"].as_str().unwrap().len() <= 256 * 1024);

    // 2. Oversized tool input / AskUser / columns + rows stay bounded and WS stays intact.
    let chat2 = env.create_chat(Some("Oversized")).await;
    let chat2_id: Uuid = chat2["id"].as_str().unwrap().parse().unwrap();
    let (_, r2) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat2_id}/messages"),
            Some(json!({ "text": "oversized_fields" })),
        )
        .await;
    let t2: Uuid = r2["turn"]["id"].as_str().unwrap().parse().unwrap();
    let turn2 = env.wait_turn_status(chat2_id, t2, &["waiting_user"]).await;

    assert!(turn2["steps"][0]["input"].is_null());
    assert!(
        turn2["ask_prompt"]["question"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 2_000
    );
    assert!(turn2["ask_prompt"]["options"].as_array().unwrap().len() <= 20);

    let res = &turn2["results"][0];
    assert_eq!(res["truncated"], true);
    let combined_bytes = serde_json::to_vec(&res["spec"]).unwrap().len()
        + serde_json::to_vec(&res["columns"]).unwrap().len()
        + serde_json::to_vec(&res["rows"]).unwrap().len();
    assert!(
        combined_bytes <= 1_048_576,
        "combined result bytes {combined_bytes} exceeded 1 MiB"
    );

    // Verify WS delivered every event for t2 under 256 KiB (well below 1 MiB /ws/app limit).
    loop {
        let msg = browser::next_event(&mut ws).await;
        if msg["type"] == "chat_turn_event" && msg["turn_id"] == t2.to_string() {
            let frame_len = serde_json::to_vec(&msg).unwrap().len();
            assert!(frame_len < 256 * 1024, "WS frame too large: {frame_len}");
            if msg["event"]["type"] == "finished" {
                break;
            }
        }
    }
}

#[sqlx::test]
async fn downgraded_or_removed_member_turns_stop_and_owner_retry_succeeds(db: PgPool) {
    let env = ChatEnv::new(db.clone()).await;
    let turn1_started = Arc::new(Notify::new());
    let seen_user_ids = Arc::new(Mutex::new(Vec::<Option<Uuid>>::new()));

    let s1 = turn1_started.clone();
    let su = seen_user_ids.clone();
    let handlers = Handlers::new().on(move |req: RunTurn, incoming: Incoming<RunTurn>| {
        let s1 = s1.clone();
        let su = su.clone();
        async move {
            su.lock().unwrap().push(req.user_id);
            if req.text == "editor_running" {
                incoming.emit(&TurnEvent::Started { model: None }).await?;
                s1.notify_one();
                incoming.stop().cancelled().await;
                return Err(Failure::new(Failure::CANCELLED, "cancelled"));
            }
            incoming
                .emit(&TurnEvent::Text {
                    block: 0,
                    text: format!("Done: {}", req.text),
                })
                .await?;
            Ok::<_, Failure>(TurnDone::default())
        }
    });
    let _runner = env.connect_runner(handlers).await;

    let editor_token = Uuid::now_v7().to_string();
    let editor_id = support::accounts::sign_in(&db, &editor_token).await;
    let editor_cookie = if env.server.state.config.is_https() {
        support::accounts::cookie(&editor_token)
    } else {
        format!("d2d_session={editor_token}")
    };
    let member_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role) VALUES ($1, $2, $3, 'editor')",
    )
    .bind(member_id)
    .bind(env.project_id)
    .bind(editor_id)
    .execute(&db)
    .await
    .unwrap();

    let chat = env.create_chat(Some("Member revocation")).await;
    let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

    let send_as_editor = |text: &str| {
        let url = env.url(&format!("/chats/{chat_id}/messages"));
        let client = env.http.clone();
        let origin = env.server.state.config.public_origin.clone();
        let cookie = editor_cookie.clone();
        let body = json!({ "text": text }).to_string();
        async move {
            let resp = client
                .post(url)
                .header(header::ORIGIN, origin)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(body)
                .send()
                .await
                .unwrap();
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap();
            let text = resp.text().await.unwrap();
            let val: Value = serde_json::from_str(&text).unwrap();
            (status, val)
        }
    };

    let (s, r1) = send_as_editor("editor_running").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let t1: Uuid = r1["turn"]["id"].as_str().unwrap().parse().unwrap();
    tokio::time::timeout(PATIENCE, turn1_started.notified())
        .await
        .unwrap();

    let (s, r2) = send_as_editor("editor_queued").await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let t2: Uuid = r2["turn"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(r2["turn"]["status"], "queued");

    // Owner downgrades editor to viewer: t1 must cancel, t2 must fail forbidden without calling runner.
    let (patch_status, _) = env
        .api(
            reqwest::Method::PATCH,
            &format!("/members/{member_id}"),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(patch_status, StatusCode::OK);

    let final_t1 = tokio::time::timeout(
        Duration::from_secs(3),
        env.wait_turn_status(chat_id, t1, &["cancelled"]),
    )
    .await
    .expect("downgrading member must cancel running turn");
    assert_eq!(final_t1["status"], "cancelled");

    let final_t2 = env.wait_turn_status(chat_id, t2, &["failed"]).await;
    assert_eq!(final_t2["error_code"], "forbidden");
    // Runner must only have seen t1, never t2!
    assert_eq!(seen_user_ids.lock().unwrap().len(), 1);

    // Owner removes member and retries t2: user_id updates to owner_id and retry succeeds.
    let (del_status, _) = env
        .api(
            reqwest::Method::DELETE,
            &format!("/members/{member_id}"),
            None,
        )
        .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);

    let (retry_status, retried) = env
        .api(
            reqwest::Method::POST,
            &format!("/chats/{chat_id}/turns/{t2}/retry"),
            None,
        )
        .await;
    assert_eq!(retry_status, StatusCode::ACCEPTED, "{retried}");
    assert_eq!(retried["user_id"], env.owner_id.to_string());

    let done_t2 = env.wait_turn_status(chat_id, t2, &["succeeded"]).await;
    assert_eq!(done_t2["answer_text"], "Done: editor_queued");
    assert_eq!(
        seen_user_ids.lock().unwrap().last().copied().flatten(),
        Some(env.owner_id)
    );
}

#[sqlx::test]
async fn cancel_immediately_on_title_updated_cancels_turn(db: PgPool) {
    let env = ChatEnv::new(db).await;
    let handlers = Handlers::new().on(|_req: RunTurn, incoming: Incoming<RunTurn>| async move {
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(150)) => {
                incoming
                    .emit(&TurnEvent::Text {
                        block: 0,
                        text: "Should not have completed".to_owned(),
                    })
                    .await?;
                Ok::<_, Failure>(TurnDone::default())
            }
            () = incoming.stop().cancelled() => {
                Err(Failure::new(Failure::CANCELLED, "cancelled"))
            }
        }
    });
    let _runner = env.connect_runner(handlers).await;
    let mut ws = env.open_browser().await;

    for round in 0..5 {
        let chat = env.create_chat(None).await;
        let chat_id: Uuid = chat["id"].as_str().unwrap().parse().unwrap();

        let post_path = format!("/chats/{chat_id}/messages");
        let post_fut = env.api(
            reqwest::Method::POST,
            &post_path,
            Some(json!({ "text": format!("Race test {round}") })),
        );

        let cancel_fut = async {
            let turn_id: Uuid = loop {
                let msg = browser::next_event(&mut ws).await;
                if msg["type"] == "chat_turn_event"
                    && msg["chat_id"] == chat_id.to_string()
                    && msg["event"]["type"] == "title_updated"
                {
                    break msg["turn_id"].as_str().unwrap().parse().unwrap();
                }
            };

            let (del_status, _) = env
                .api(
                    reqwest::Method::DELETE,
                    &format!("/chats/{chat_id}/turns/{turn_id}"),
                    None,
                )
                .await;
            assert_eq!(del_status, StatusCode::NO_CONTENT);
            turn_id
        };

        let ((post_status, _), turn_id) = tokio::join!(post_fut, cancel_fut);
        assert_eq!(post_status, StatusCode::ACCEPTED);

        let final_turn = env
            .wait_turn_status(chat_id, turn_id, &["cancelled", "succeeded", "failed"])
            .await;
        assert_eq!(
            final_turn["status"], "cancelled",
            "round {round} escaped cancellation: {final_turn}"
        );
    }
}
