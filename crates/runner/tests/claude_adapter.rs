//! The adapter with a shell script in the place of Claude Code, started through the real
//! launcher.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use data2dash_protocol::agents::{AgentState, TurnDone};
use data2dash_runner::{
    agents::{
        AgentAdapter, AgentError, AgentEvent, Login, Turn,
        claude::{ClaudeAdapter, ClaudeOptions},
        login_home,
    },
    launcher::{Launcher, UserSwitch, spec::ResourceLimits},
    layout::DataLayout,
    secrets::SecretBytes,
    wizard::config_store::AuthMethod,
};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const VERSION: &str = "echo '2.1.355 (Claude Code)'";

/// A data folder of its own with the script as the program.
struct Runner {
    folder: PathBuf,
    layout: DataLayout,
    adapter: ClaudeAdapter,
}

impl Runner {
    fn new() -> Self {
        Self::with_wall_time(ClaudeOptions::default().limits.wall_time)
    }

    fn with_wall_time(wall_time: Duration) -> Self {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(Uuid::now_v7().to_string());
        let layout = DataLayout::init(&folder, None).unwrap();
        let options = ClaudeOptions {
            api_address: None,
            limits: ResourceLimits {
                // Without separate users the limit counts everything that the developer runs.
                max_processes: 4096,
                wall_time,
                ..ClaudeOptions::default().limits
            },
        };
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        let adapter = ClaudeAdapter::new(layout.clone(), launcher, options);
        Self {
            folder,
            layout,
            adapter,
        }
    }

    fn program(&self) -> PathBuf {
        self.layout.agent_bin_dir().join("claude")
    }

    fn install(&self, script: &str) {
        let path = self.program();
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// A file that the script writes beside itself.
    fn beside(&self, ending: &str) -> PathBuf {
        self.program().with_extension(ending)
    }

    fn login(&self) -> Login {
        Login {
            method: AuthMethod::AnthropicApiKey,
            home: login_home(&self.layout, AuthMethod::AnthropicApiKey),
            key: Some(SecretBytes::new(b"sk-ant-made-up".to_vec())),
            provider_url: None,
            model: None,
        }
    }

    async fn turn(
        &self,
        events: mpsc::Sender<AgentEvent>,
        stop: CancellationToken,
    ) -> Result<TurnDone, AgentError> {
        let turn = Turn {
            login: self.login(),
            session: None,
            text: "hi".to_owned(),
            instructions: "You are a test.".to_owned(),
            tools: None,
        };
        timeout(
            Duration::from_secs(60),
            self.adapter.run(turn, events, stop),
        )
        .await
        .expect("the turn ends")
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// A script that prints one of the files in `tests/claude` for a message.
fn plays(file: &str, then: &str) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/claude")
        .join(file);
    format!(
        "case $1 in\n--version) {VERSION} ;;\n*) cat '{}'; {then} ;;\nesac",
        file.display()
    )
}

/// A dead process can stay as a zombie until its new parent collects it.
async fn assert_gone(pid_file: &Path) {
    let pid = fs::read_to_string(pid_file).unwrap();
    let stat = format!("/proc/{}/stat", pid.trim());
    for _ in 0..50 {
        match fs::read_to_string(&stat) {
            Ok(line) if !line.rsplit_once(") ").unwrap().1.starts_with('Z') => {
                sleep(Duration::from_millis(20)).await;
            }
            _ => return,
        }
    }
    panic!("process {} lives", pid.trim());
}

#[tokio::test]
async fn a_recording_is_a_whole_turn() {
    let runner = Runner::new();
    runner.install(&plays("recorded/text.jsonl", "exit 0"));
    let (sender, mut events) = mpsc::channel(64);

    let result = runner.turn(sender, CancellationToken::new()).await;

    let done = TurnDone {
        input_tokens: 10,
        output_tokens: 5,
    };
    assert_eq!(result, Ok(done));
    assert!(matches!(
        events.recv().await,
        Some(AgentEvent::Ready { .. })
    ));
}

#[tokio::test]
async fn an_old_version_starts_nothing() {
    let runner = Runner::new();
    let missing = runner.adapter.check(&runner.login()).await.unwrap();
    assert_eq!(missing.state, AgentState::NotInstalled);

    runner.install(
        "case $1 in\n--version) echo '2.1.354 (Claude Code)' ;;\n*) : > \"$0.started\" ;;\nesac",
    );
    let (sender, _events) = mpsc::channel(64);
    let result = runner.turn(sender, CancellationToken::new()).await;

    let outdated = AgentError::Outdated {
        found: "2.1.354".to_owned(),
        minimum: "2.1.355",
    };
    assert_eq!(result, Err(outdated));
    assert!(!runner.beside("started").exists());
    let status = runner.adapter.check(&runner.login()).await.unwrap();
    assert_eq!(status.state, AgentState::Outdated);
    assert_eq!(status.version.as_deref(), Some("2.1.354"));
}

#[tokio::test]
async fn a_version_check_that_hangs_is_not_an_old_version() {
    let runner = Runner::with_wall_time(Duration::from_secs(1));
    runner.install("exec sleep 60");

    let status = runner.adapter.check(&runner.login()).await;

    assert!(matches!(status, Err(AgentError::Failed(_))), "{status:?}");
}

#[tokio::test]
async fn a_process_that_left_the_group_does_not_hold_the_turn() {
    let runner = Runner::new();
    // It keeps only the error output, and fails without a result.
    runner.install(&format!(
        r#"case $1 in
--version) {VERSION} ;;
*) setsid sh -c 'echo $$ > "$1"; exec sleep 30' sh "$0.left" > /dev/null &
while [ ! -s "$0.left" ]; do sleep 0.02; done
exit 1 ;;
esac"#
    ));
    let (sender, _events) = mpsc::channel(64);

    let started = Instant::now();
    let result = runner.turn(sender, CancellationToken::new()).await;

    let took = started.elapsed();
    let left = fs::read_to_string(runner.beside("left")).unwrap();
    let ended = std::process::Command::new("kill").arg(left.trim()).status();
    assert!(matches!(result, Err(AgentError::Failed(_))), "{result:?}");
    assert!(took < Duration::from_secs(15), "{took:?}");
    assert!(ended.unwrap().success(), "it lived through the whole turn");
}

#[tokio::test]
async fn an_extra_tool_stops_the_program() {
    let runner = Runner::new();
    let then = "echo $$ > \"$0.pid\"; exec sleep 60";
    runner.install(&plays("from_docs/extra_tool.jsonl", then));
    let (sender, mut events) = mpsc::channel(64);

    let started = Instant::now();
    let result = runner.turn(sender, CancellationToken::new()).await;

    assert_eq!(result, Err(AgentError::ToolsNotAllowed));
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(events.recv().await, None);
    // The adapter can be so fast that the script has not written its number yet.
    if runner.beside("pid").exists()
        && !fs::read_to_string(runner.beside("pid")).unwrap().is_empty()
    {
        assert_gone(&runner.beside("pid")).await;
    }
}

#[tokio::test]
async fn cancel_ends_within_three_seconds() {
    let runner = Runner::new();
    // Both ignore SIGTERM, and the child also outlives its parent.
    let then = r#"trap "" TERM
sh -c 'trap "" TERM; echo $$ > "$1"; exec sleep 60' sh "$0.child" &
echo $$ > "$0.pid"; wait"#;
    runner.install(&plays("recorded/text.jsonl", then).replace("cat ", "head -n 1 "));
    let (sender, mut events) = mpsc::channel(64);
    let stop = CancellationToken::new();

    let cancel = async {
        assert!(matches!(
            events.recv().await,
            Some(AgentEvent::Ready { .. })
        ));
        timeout(Duration::from_secs(30), async {
            for name in ["child", "pid"] {
                while fs::read_to_string(runner.beside(name)).map_or(true, |pid| pid.is_empty()) {
                    sleep(Duration::from_millis(20)).await;
                }
            }
        })
        .await
        .expect("the child starts");
        stop.cancel();
        Instant::now()
    };
    let (result, cancelled_at) = tokio::join!(runner.turn(sender, stop.clone()), cancel);

    assert_eq!(result, Err(AgentError::Cancelled));
    assert!(cancelled_at.elapsed() < Duration::from_secs(3));
    assert_gone(&runner.beside("pid")).await;
    assert_gone(&runner.beside("child")).await;
}
