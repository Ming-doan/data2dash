//! The status of the AI program of a runner, and a chat message, over a real runner connection.

mod runner_support;
mod support;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};

use axum::http::{Method, StatusCode};
use data2dash_protocol::{
    Failure, Handlers, Item,
    agents::{AgentState, AgentStatus, DeleteSession, GetAgentStatus, RunTurn, TurnEvent},
    identity::PairingCode,
};
use data2dash_runner::{
    agents::{
        Agents, Chats, TurnLimits,
        claude::{ClaudeAdapter, ClaudeOptions},
    },
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
    connectors::{ConnectorRegistry, source_secrets::SourceSecrets},
    credentials::StoredCredentials,
    features::{self, FeatureContext},
    files::Files,
    launcher::{Launcher, UserSwitch, spec::ResourceLimits},
    layout::DataLayout,
    projects::ProjectRegistry,
    secrets::SecretStore,
    wizard::config_store::{ANTHROPIC_KEY_ID, AgentKind, AiConfig, AuthMethod},
};
use runner_support::{
    FAST, PATIENCE, TestServer, known,
    pairing::{Owner, credentials, start},
};
use rustls::RootCertStore;
use serde_json::Value;
use sqlx::PgPool;
use support::folder::TestFolder;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

/// Connects a runner that answers with `handlers`, until the guard is dropped.
async fn connect(
    server: &TestServer,
    credentials: StoredCredentials,
    handlers: Handlers,
) -> DropGuard {
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let network = Network {
        proxy: ProxySettings::default(),
        trust: Trust::only(RootCertStore::empty()),
    };
    let client = Client {
        timing: FAST,
        ..Client::new(address, network, credentials, handlers)
    };
    let stop = CancellationToken::new();
    let (sender, mut status) = watch::channel(Status::Connecting);
    tokio::spawn(client.run(sender, stop.clone()));
    let online = status.wait_for(|status| matches!(status, Status::Online(_)));
    timeout(PATIENCE, online)
        .await
        .expect("the runner is online soon")
        .unwrap();
    stop.drop_guard()
}

/// A runner whose plan sign-in ends at `ends`.
async fn runner_with_login(
    server: &TestServer,
    code: &PairingCode,
    ends: Option<String>,
) -> (TestFolder, DropGuard) {
    let folder = TestFolder::new();
    let handlers = Handlers::new().on(move |_: GetAgentStatus, _| {
        let status = AgentStatus {
            agent: "claude".to_owned(),
            state: AgentState::Ready,
            version: Some("2.1.355".to_owned()),
            minimum_version: Some("2.1.355".to_owned()),
            login_method: Some("claude-plan".to_owned()),
            login_ends_at: ends.clone(),
        };
        async move { Ok::<_, Failure>(status) }
    });
    let credentials = credentials(server, &folder, Some(code));
    let guard = connect(server, credentials, handlers).await;
    (folder, guard)
}

async fn agent(owner: &Owner, runner_id: Uuid) -> (StatusCode, Value) {
    let path = format!("/{runner_id}/agent");
    owner.request(Method::GET, &path, None).await
}

#[sqlx::test]
async fn a_sign_in_that_ends_within_ten_days_ends_soon(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let now = OffsetDateTime::now_utc();

    for (days, soon) in [
        (Some(11), false),
        (Some(10), true),
        (Some(1), true),
        (Some(-1), true),
        (None, false),
    ] {
        let (runner_id, code) = owner.create().await;
        let ends = days.map(|days| (now + time::Duration::days(days)).format(&Rfc3339).unwrap());
        let _runner = runner_with_login(&server, &code, ends.clone()).await;
        known(&server.state, runner_id).await;

        let (status, body) = agent(&owner, runner_id).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ends_soon"], soon, "{days:?}");
        assert_eq!(body["login_ends_at"].as_str(), ends.as_deref());
        assert_eq!(body["state"], "ready");
        assert_eq!(body["login_method"], "claude-plan");
    }
}

/// Every row of every table. Sessions change with each request of a browser.
async fn everything(db: &PgPool) -> String {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables
         WHERE schemaname = 'public' AND tablename <> 'sessions' ORDER BY 1",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let mut all = String::new();
    for table in tables {
        let rows = format!(
            r#"SELECT coalesce(string_agg(to_jsonb(t)::text, ',' ORDER BY to_jsonb(t)::text), '')
               FROM "{table}" t"#
        );
        let rows: String = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .fetch_one(db)
            .await
            .unwrap();
        all += &format!("{table}: {rows}\n");
    }
    all
}

#[sqlx::test]
async fn only_the_owner_asks_an_online_runner_and_nothing_is_stored(db: PgPool) {
    let server = start(db.clone()).await;
    let (ada, eve) = (Owner::new(&server).await, Owner::new(&server).await);
    let (runner_id, code) = ada.create().await;

    let (status, body) = agent(&ada, runner_id).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("runner_offline"))
    );

    let _runner = runner_with_login(&server, &code, None).await;
    known(&server.state, runner_id).await;
    assert_eq!(agent(&eve, runner_id).await.0, StatusCode::NOT_FOUND);
    assert_eq!(agent(&ada, Uuid::now_v7()).await.0, StatusCode::NOT_FOUND);

    // The database hears of the connection a moment later.
    sleep(Duration::from_millis(500)).await;
    let before = everything(&db).await;
    assert_eq!(agent(&ada, runner_id).await.0, StatusCode::OK);
    assert_eq!(everything(&db).await, before);
}

#[sqlx::test]
async fn an_older_runner_is_reported_as_outdated(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let credentials = credentials(&server, &folder, Some(&code));
    let _runner = connect(&server, credentials, Handlers::new()).await;
    known(&server.state, runner_id).await;

    let (status, body) = agent(&owner, runner_id).await;

    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("runner_outdated"))
    );
}

/// An answer of the real program.
const RECORDING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../runner/tests/claude/recorded/text.jsonl"
);

/// The handlers of the real runner, with a script in the place of Claude Code. `message` is what
/// the script does for a message.
fn runner_with_program(
    layout: &DataLayout,
    credentials: &StoredCredentials,
    message: &str,
) -> Handlers {
    let script = format!(
        "#!/bin/sh\ncase $1 in\n--version) echo '2.1.355 (Claude Code)' ;;\n\
         *) {message} ;;\nesac\n"
    );
    let program = layout.agent_bin_dir().join("claude");
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

    let config = AiConfig {
        agent: AgentKind::Claude,
        auth_method: AuthMethod::AnthropicApiKey,
        provider_url: None,
        model: None,
    };
    config.save(layout).unwrap();
    let secrets = Arc::new(SecretStore::open(&layout.secrets_dir()).unwrap());
    secrets
        .put("ai", ANTHROPIC_KEY_ID, b"sk-ant-made-up")
        .unwrap();

    let mut options = ClaudeOptions::default();
    // Without separate users the limit counts everything that the developer runs.
    options.limits = ResourceLimits {
        max_processes: 4096,
        ..options.limits
    };
    let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
    let claude = ClaudeAdapter::new(layout.clone(), launcher, options);
    let agents = Agents::new(
        layout.clone(),
        Chats::open(layout).unwrap(),
        TurnLimits::default(),
        vec![(AgentKind::Claude, Arc::new(claude))],
    );
    let projects = Arc::new(ProjectRegistry::open(layout, None).unwrap());
    let files = Files::for_tests(layout, &projects);
    features::handlers(FeatureContext {
        identity: credentials.identity_arc(),
        source_secrets: Arc::new(SourceSecrets::new(secrets)),
        projects,
        connectors: Arc::new(ConnectorRegistry::new()),
        files,
        agents: Arc::new(agents),
        queries: Arc::new(data2dash_runner::queries::Engine::open(layout.results_dir()).unwrap()),
        scripts: data2dash_runner::scripts::unavailable_for_context(
            layout,
            UserSwitch::CurrentUser,
        ),
    })
}

/// A dead process can stay as a zombie until its new parent collects it.
fn runs(pid: &str) -> bool {
    fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
        .is_ok_and(|line| !line.rsplit_once(") ").unwrap().1.starts_with('Z'))
}

#[sqlx::test]
async fn a_dropped_turn_stops_the_ai_program(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    // Before the first file in the folder, or it looks like the folder of something else.
    let layout = DataLayout::init(&folder, None).unwrap();
    let credentials = credentials(&server, &folder, Some(&code));
    // It starts an answer and then never ends.
    let message = format!("echo $$ > \"$0.pid\"; head -n 1 '{RECORDING}'; exec sleep 60");
    let handlers = runner_with_program(&layout, &credentials, &message);
    let _runner = connect(&server, credentials, handlers).await;
    let peer = known(&server.state, runner_id).await;
    let turn = RunTurn {
        turn_id: Uuid::now_v7(),
        chat_id: Uuid::now_v7(),
        project_id: Uuid::now_v7(),
        text: "hi".to_owned(),
        user_id: None,
        context: None,
        tool_groups: Vec::new(),
    };

    let call = peer.call(turn, Duration::from_secs(60)).await.unwrap();
    let first = timeout(PATIENCE, call.next()).await.expect("it starts");
    assert!(
        matches!(first, Ok(Some(Item::Event(TurnEvent::Started { .. })))),
        "{first:?}"
    );
    let pid_file = Path::new(&*folder).join("agent/bin/claude.pid");
    let pid = fs::read_to_string(pid_file).unwrap();
    assert!(runs(&pid));
    drop(call);

    timeout(Duration::from_secs(3), async {
        while runs(&pid) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the program stops within 3 seconds");
}

#[sqlx::test]
async fn a_chat_that_is_used_again_can_be_deleted_again(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (runner_id, code) = owner.create().await;
    let folder = TestFolder::new();
    let layout = DataLayout::init(&folder, None).unwrap();
    let credentials = credentials(&server, &folder, Some(&code));
    let message = format!("cat '{RECORDING}'");
    let handlers = runner_with_program(&layout, &credentials, &message);
    let _runner = connect(&server, credentials, handlers).await;
    let peer = known(&server.state, runner_id).await;
    let chats = Chats::open(&layout).unwrap();
    let (chat_id, project_id) = (Uuid::now_v7(), Uuid::now_v7());

    for round in 1..=2 {
        let turn = RunTurn {
            turn_id: Uuid::now_v7(),
            chat_id,
            project_id,
            text: "hi".to_owned(),
            user_id: None,
            context: None,
            tool_groups: Vec::new(),
        };
        let call = peer.call(turn, Duration::from_secs(60)).await.unwrap();
        timeout(PATIENCE, call.answer())
            .await
            .expect("it ends")
            .unwrap();
        assert!(chats.find(chat_id).unwrap().is_some(), "turn {round}");

        let delete = DeleteSession {
            idempotency_key: Uuid::now_v7(),
            chat_id,
        };
        let call = peer.call(delete, Duration::from_secs(60)).await.unwrap();
        timeout(PATIENCE, call.answer())
            .await
            .expect("it ends")
            .unwrap();
        assert!(chats.find(chat_id).unwrap().is_none(), "delete {round}");
    }
}
