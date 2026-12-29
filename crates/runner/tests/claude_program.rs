//! The real Claude Code against a local server that plays the Messages API. No account is used
//! and no model is asked. `docs/agents.md` says how to record the fixtures again.

#[path = "claude/api.rs"]
mod api;

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use api::{Answer, Api};
use data2dash_protocol::agents::{TurnDone, TurnEvent};
use data2dash_runner::{
    agents::{
        AgentAdapter, AgentError, AgentEvent, Login, SessionId, ToolServer, Turn,
        claude::{ClaudeAdapter, ClaudeOptions, MINIMUM_VERSION},
        login_home,
    },
    launcher::{Launcher, UserSwitch, spec::ResourceLimits},
    layout::DataLayout,
    secrets::SecretBytes,
    wizard::{config_store::AuthMethod, install_ai::Installer},
};
use serde_json::{Value, json};
use tokio::{
    sync::{OnceCell, mpsc},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const KEY: &str = "sk-ant-made-up";
const PATIENCE: Duration = Duration::from_secs(90);
const QUERY: &str = "mcp__data2dash__run_query";

/// The program of the minimum version, downloaded once and kept in `target/test-programs`. The
/// installer checks it with the vendor's checksum.
async fn program() -> &'static Path {
    static PROGRAM: OnceCell<PathBuf> = OnceCell::const_new();
    PROGRAM
        .get_or_init(|| async {
            let target = Path::new(env!("CARGO_TARGET_TMPDIR")).parent().unwrap();
            let root = target.join(format!("test-programs/claude-{MINIMUM_VERSION}"));
            let layout = DataLayout::init(&root, None).unwrap();
            let path = layout.agent_bin_dir().join("claude");
            if !path.is_file() {
                let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
                Installer::new(&layout, &launcher)
                    .unwrap()
                    .install_claude(Some(MINIMUM_VERSION))
                    .await
                    .unwrap();
            }
            path
        })
        .await
}

/// A data folder of its own with the real program in it.
struct Runner {
    folder: PathBuf,
    layout: DataLayout,
    launcher: Launcher,
}

impl Runner {
    async fn new() -> Self {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(Uuid::now_v7().to_string());
        let layout = DataLayout::init(&folder, None).unwrap();
        symlink(program().await, layout.agent_bin_dir().join("claude")).unwrap();
        fs::create_dir(folder.join("stub")).unwrap();
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        Self {
            folder,
            layout,
            launcher,
        }
    }

    /// Puts a shell script in the place of the program. `$real` is the program.
    async fn wrap(&self, script: &str) {
        let path = self.layout.agent_bin_dir().join("claude");
        fs::remove_file(&path).unwrap();
        let real = program().await.display();
        write_program(&path, &format!("#!/bin/sh\nreal='{real}'\n{script}\n"));
    }

    fn adapter(&self, api: &Api) -> ClaudeAdapter {
        let options = ClaudeOptions {
            api_address: Some(api.address.clone()),
            limits: ResourceLimits {
                // Without separate users the limit counts everything that the developer runs.
                max_processes: 4096,
                ..ClaudeOptions::default().limits
            },
        };
        ClaudeAdapter::new(self.layout.clone(), self.launcher.clone(), options)
    }

    fn login(&self, method: AuthMethod) -> Login {
        let key = (method == AuthMethod::AnthropicApiKey)
            .then(|| SecretBytes::new(KEY.as_bytes().to_vec()));
        Login {
            method,
            home: login_home(&self.layout, method),
            key,
            provider_url: None,
            model: None,
        }
    }

    fn turn(&self, text: &str) -> Turn {
        Turn {
            login: self.login(AuthMethod::AnthropicApiKey),
            session: None,
            text: text.to_owned(),
            instructions: "You are a test.".to_owned(),
            tools: None,
        }
    }

    fn tools(&self, slow: bool) -> ToolServer {
        let program = self.folder.join("tool_server.sh");
        write_program(&program, include_str!("claude/tool_server.sh"));
        let mut env = vec![(
            "STUB_FOLDER".to_owned(),
            self.folder.join("stub").display().to_string().into(),
        )];
        if slow {
            env.push(("STUB_SLOW".to_owned(), "1".to_owned().into()));
        }
        ToolServer {
            program,
            args: Vec::new(),
            env,
            tools: vec!["run_query".to_owned(), "ask_user".to_owned()],
        }
    }

    /// A made-up plan login.
    fn credentials(&self, method: AuthMethod, content: &str) {
        let folder = login_home(&self.layout, method).join(".claude");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(".credentials.json"), content).unwrap();
    }

    fn session_file(&self, session: &SessionId) -> PathBuf {
        let projects =
            login_home(&self.layout, AuthMethod::AnthropicApiKey).join(".claude/projects");
        let name = format!("{}.jsonl", session.0);
        fs::read_dir(projects)
            .unwrap()
            .map(|folder| folder.unwrap().path().join(&name))
            .find(|file| file.is_file())
            .expect("the session has a file")
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn write_program(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

async fn run(
    adapter: &ClaudeAdapter,
    turn: Turn,
) -> (Vec<AgentEvent>, Result<TurnDone, AgentError>) {
    let (sender, mut receiver) = mpsc::channel(64);
    let run = adapter.run(turn, sender, CancellationToken::new());
    let mut events = Vec::new();
    let collect = async {
        while let Some(event) = receiver.recv().await {
            events.push(event);
        }
    };
    let (result, ()) = timeout(PATIENCE, async { tokio::join!(run, collect) })
        .await
        .expect("the program ends");
    (events, result)
}

fn session(events: &[AgentEvent]) -> SessionId {
    match events.first() {
        Some(AgentEvent::Ready { session, .. }) => session.clone(),
        other => panic!("no start: {other:?}"),
    }
}

/// The text of the answer as it arrived.
fn text(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Progress(TurnEvent::Text { text, .. }) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Whether each tool call succeeded.
fn finished(events: &[AgentEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Progress(TurnEvent::ToolFinished { ok, .. }) => Some(*ok),
            _ => None,
        })
        .collect()
}

#[tokio::test]
#[ignore = "downloads Claude Code"]
async fn reads_no_marker_file_and_runs_no_shell() {
    let runner = Runner::new().await;
    let marker = format!("MARKER-{}", Uuid::now_v7());
    let secret = format!("SECRET-{}", Uuid::now_v7());
    let file = runner.folder.join("marker.txt");
    fs::write(&file, &marker).unwrap();
    runner.credentials(AuthMethod::AnthropicApiKey, &secret);
    let mut requests = Vec::new();

    for text in [
        format!("Read @{}", file.display()),
        "Read @~/.claude/.credentials.json".to_owned(),
        "/context".to_owned(),
    ] {
        let api = Api::start(Answer::Text).await;
        let (_, result) = run(&runner.adapter(&api), runner.turn(&text)).await;
        result.unwrap();
        requests.extend(api.received());
    }

    let shell = runner.folder.join("made-by-the-shell");
    let web = Api::start(Answer::Text).await;
    let api = Api::start(Answer::Tools(vec![
        (
            "Bash",
            json!({ "command": format!("touch {}", shell.display()) }),
        ),
        ("Read", json!({ "file_path": file })),
        (
            "WebFetch",
            json!({ "url": web.address, "prompt": "Read it." }),
        ),
    ]))
    .await;
    let text = format!("Read {} and run a shell command.", file.display());
    let (events, result) = run(&runner.adapter(&api), runner.turn(&text)).await;
    result.unwrap();
    requests.extend(api.received());

    assert_eq!(finished(&events), [false, false, false]);
    assert!(!shell.exists());
    assert!(web.received().is_empty());
    for request in &requests {
        assert!(!request.contains(&marker), "{request}");
        assert!(!request.contains(&secret), "{request}");
    }

    // The control: without `client_composed` the program does read the file, so the test works.
    runner
        .wrap(r#"case $1 in -p) sed -u 's/"client_composed":true/"client_composed":false/' | "$real" "$@" ;; *) exec "$real" "$@" ;; esac"#)
        .await;
    let api = Api::start(Answer::Text).await;
    let text = format!("Read @{}", file.display());
    run(&runner.adapter(&api), runner.turn(&text))
        .await
        .1
        .unwrap();
    assert!(api.received().iter().any(|it| it.contains(&marker)));
}

#[tokio::test]
#[ignore = "downloads Claude Code"]
async fn continues_a_session_in_a_new_process() {
    let runner = Runner::new().await;
    let api = Api::start(Answer::Text).await;
    let first = runner.turn("Remember the number 4711.");
    let (events, result) = run(&runner.adapter(&api), first).await;
    result.unwrap();
    let session = session(&events);

    // A new adapter and a new process, as after a restart of the runner.
    let api = Api::start(Answer::Text).await;
    let mut second = runner.turn("Which number?");
    second.session = Some(session.clone());
    let (events, result) = run(&runner.adapter(&api), second).await;

    result.unwrap();
    assert_eq!(self::session(&events), session);
    // The first answer does not come again.
    assert_eq!(text(&events), "Hello there.");
    assert!(api.received().iter().any(|it| it.contains("4711")));
}

#[tokio::test]
#[ignore = "downloads Claude Code"]
async fn cancel_ends_program_and_tool_server() {
    let runner = Runner::new().await;
    let api = Api::start(Answer::Tools(vec![(QUERY, json!({ "q": "x" }))])).await;
    let adapter = runner.adapter(&api);
    let mut turn = runner.turn("Run the query.");
    turn.tools = Some(runner.tools(true));
    let (sender, mut events) = mpsc::channel(64);
    let stop = CancellationToken::new();
    let running = adapter.run(turn, sender, stop.clone());

    let cancel = async {
        let called = runner.folder.join("stub/called");
        timeout(PATIENCE, async {
            while !called.exists() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the tool is called");
        stop.cancel();
        Instant::now()
    };
    let drain = async { while events.recv().await.is_some() {} };
    let (result, cancelled_at, ()) = tokio::join!(running, cancel, drain);

    assert_eq!(result, Err(AgentError::Cancelled));
    assert!(cancelled_at.elapsed() < Duration::from_secs(3));
    let pids = fs::read_to_string(runner.folder.join("stub/pids")).unwrap();
    for pid in pids.split_whitespace() {
        assert_gone(pid).await;
    }
}

/// A dead process can stay as a zombie until its new parent collects it.
async fn assert_gone(pid: &str) {
    let stat = format!("/proc/{pid}/stat");
    for _ in 0..50 {
        match fs::read_to_string(&stat) {
            Ok(line) if !line.rsplit_once(") ").unwrap().1.starts_with('Z') => {
                sleep(Duration::from_millis(20)).await;
            }
            _ => return,
        }
    }
    panic!("process {pid} lives");
}

#[tokio::test]
#[ignore = "downloads Claude Code"]
async fn keeps_a_session_of_40_days() {
    let runner = Runner::new().await;
    let api = Api::start(Answer::Text).await;
    let (events, result) = run(&runner.adapter(&api), runner.turn("First.")).await;
    result.unwrap();
    let old = session(&events);
    let file = runner.session_file(&old);
    let swept =
        login_home(&runner.layout, AuthMethod::AnthropicApiKey).join(".claude/.last-cleanup");

    // The program deletes old sessions some seconds after it starts, so a turn must last longer.
    let long_turn = async || {
        let age = Duration::from_secs(40 * 24 * 60 * 60);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
        // With this file the program waits ten minutes.
        let _ = fs::remove_file(&swept);
        let api = Api::start(Answer::Late(Duration::from_secs(25))).await;
        let turn = runner.turn("Another.");
        run(&runner.adapter(&api), turn).await.1.unwrap();
        assert!(swept.is_file(), "the program did not clean up");
    };

    long_turn().await;
    assert!(file.is_file());
    let api = Api::start(Answer::Text).await;
    let mut again = runner.turn("Again.");
    again.session = Some(old);
    run(&runner.adapter(&api), again).await.1.unwrap();

    // The control: with the 30 days of the program the file goes, so the test works.
    runner
        .wrap(
            r#"for arg; do
  shift
  case $arg in *cleanupPeriodDays*) arg='{"cleanupPeriodDays":30}' ;; esac
  set -- "$@" "$arg"
done
exec "$real" "$@""#,
        )
        .await;
    long_turn().await;
    assert!(!file.exists());
}

#[tokio::test]
#[ignore = "downloads Claude Code"]
async fn the_tool_server_does_not_see_the_key() {
    let runner = Runner::new().await;
    let api = Api::start(Answer::Tools(vec![(QUERY, json!({ "q": "x" }))])).await;
    let mut turn = runner.turn("Run the query.");
    turn.tools = Some(runner.tools(false));

    let (events, result) = run(&runner.adapter(&api), turn).await;

    result.unwrap();
    assert_eq!(finished(&events), [true]);
    let seen = fs::read_to_string(runner.folder.join("stub/env")).unwrap();
    assert!(seen.contains("STUB_FOLDER="), "{seen}");
    assert!(!seen.contains("ANTHROPIC_API_KEY"), "{seen}");
    assert!(!seen.contains(KEY), "{seen}");
}

/// Writes down what the program prints, as the adapter starts it. It passes the text on only at
/// the end, because the adapter can stop the program at any line.
const RECORD: &str = r#"case $1 in
-p) "$real" "$@" > "$0.turn"; cat "$0.turn" ;;
auth) "$real" "$@" > "$0.status"; cat "$0.status" ;;
*) exec "$real" "$@" ;;
esac"#;

struct Recording {
    name: &'static str,
    lines: Vec<Value>,
}

impl Runner {
    /// The lines of one recording, without any path or address of this machine.
    fn recorded(&self, name: &'static str, kind: &str, api: &Api) -> Recording {
        let file = self.layout.agent_bin_dir().join(format!("claude.{kind}"));
        let printed = fs::read_to_string(file)
            .unwrap()
            .replace(&self.folder.display().to_string(), "/var/lib/data2dash")
            .replace(&api.address, "https://api.example.com");
        let lines = serde_json::Deserializer::from_str(&printed)
            .into_iter()
            .map(|line| {
                let mut line: Value = line.unwrap();
                // A socket under /tmp, named after a process of this machine.
                if let Some(socket) = line.get_mut("messaging_socket_path") {
                    *socket = json!("");
                }
                line
            })
            .collect();
        Recording { name, lines }
    }
}

async fn record_turn(
    name: &'static str,
    answer: Answer,
    edit: fn(&Runner, &mut Turn),
) -> Recording {
    let runner = Runner::new().await;
    runner.wrap(RECORD).await;
    let api = Api::start(answer).await;
    let mut turn = runner.turn("hi");
    edit(&runner, &mut turn);
    let _ = run(&runner.adapter(&api), turn).await;
    runner.recorded(name, "turn", &api)
}

async fn record_status(name: &'static str, method: AuthMethod, plan: bool) -> Recording {
    let runner = Runner::new().await;
    runner.wrap(RECORD).await;
    let mut login = runner.login(method);
    if name == "status_none" {
        login.key = None;
    }
    if plan {
        // Made up. The dates are far in the future.
        runner.credentials(
            method,
            &json!({ "claudeAiOauth": {
                "accessToken": "made-up", "refreshToken": "made-up",
                "expiresAt": 1_830_297_600_000_u64,
                "refreshTokenExpiresAt": 1_830_297_600_000_u64,
                "scopes": ["user:inference", "user:profile"], "subscriptionType": "max",
            }})
            .to_string(),
        );
    }
    fs::create_dir_all(&login.home).unwrap();
    let api = Api::start(Answer::Text).await;
    runner.adapter(&api).auth_status(&login).await.unwrap();
    runner.recorded(name, "status", &api)
}

async fn recordings() -> Vec<Recording> {
    let call = |name| Answer::Tools(vec![(name, json!({ "q": "x", "command": "id" }))]);
    let with_tools: fn(&Runner, &mut Turn) = |runner, turn| turn.tools = Some(runner.tools(false));
    let plain: fn(&Runner, &mut Turn) = |_, _| {};
    vec![
        record_turn("text", Answer::Text, plain).await,
        record_turn("tool_call", call(QUERY), with_tools).await,
        record_turn("bash_refused", call("Bash"), with_tools).await,
        record_turn("cut_stream", Answer::Cut, plain).await,
        record_turn("broken_start", Answer::BrokenStart, plain).await,
        record_turn("error_in_block", Answer::ErrorInBlock, plain).await,
        record_turn("no_stream", Answer::NoStream, plain).await,
        record_turn("no_login", Answer::Text, |runner, turn| {
            turn.login = runner.login(AuthMethod::ClaudePlan);
        })
        .await,
        record_turn("error_401", Answer::Error(401), plain).await,
        record_turn("error_404", Answer::Error(404), plain).await,
        record_turn("error_429", Answer::Error(429), plain).await,
        record_turn("resume_missing", Answer::Text, |_, turn| {
            turn.session = Some(SessionId("01900000-0000-7000-8000-000000000000".to_owned()));
        })
        .await,
        record_turn("no_tool_server", Answer::Text, |runner, turn| {
            let mut tools = runner.tools(false);
            tools.program = "/nonexistent".into();
            turn.tools = Some(tools);
        })
        .await,
        record_status("status_none", AuthMethod::AnthropicApiKey, false).await,
        record_status("status_key", AuthMethod::AnthropicApiKey, false).await,
        record_status("status_plan", AuthMethod::ClaudePlan, true).await,
    ]
}

/// The kinds of the lines and the fields that the adapter reads. Lines that it ignores are left
/// out, because their number can change.
fn shape(lines: &[Value]) -> Vec<String> {
    let read = |line: &&Value| match line["type"].as_str() {
        Some("system") => matches!(line["subtype"].as_str(), Some("init" | "api_retry")),
        kind => kind != Some("rate_limit_event"),
    };
    lines
        .iter()
        .filter(read)
        .map(|line| {
            let blocks: Vec<String> = line["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|block| format!("{}:{}:{}", block["type"], block["name"], block["is_error"]))
                .collect();
            let fields = [
                "type",
                "subtype",
                "error",
                "is_error",
                "startup_failure_reason",
                "tools",
                "apiKeySource",
                "claude_code_version",
                "loggedIn",
                "authMethod",
            ];
            let present = ["session_id", "usage", "retry_delay_ms", "loginExpiresAt"]
                .map(|name| !line[name].is_null());
            format!(
                "{} {} {} {:?} {blocks:?}",
                json!(fields.map(|name| &line[name])),
                line["event"]["type"],
                line["event"]["delta"]["type"],
                present,
            )
        })
        .collect()
}

#[tokio::test]
#[ignore = "downloads Claude Code"]
async fn recordings_are_current() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/claude/recorded");
    let record = std::env::var_os("D2D_RECORD").is_some();
    for Recording { name, lines } in recordings().await {
        let file = folder.join(format!("{name}.jsonl"));
        if record {
            let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
            fs::write(&file, text).unwrap();
            continue;
        }
        let kept: Vec<Value> = fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(shape(&lines), shape(&kept), "{name}");
    }
}
