//! Claude Code, started once for each message.

mod command;
pub mod home;
mod status;
mod stream;

use std::{path::PathBuf, time::Duration};

use data2dash_protocol::agents::{AgentState, AgentStatus, TurnDone};
use futures_util::{StreamExt, future::BoxFuture};
use tokio::{
    io::AsyncWriteExt,
    sync::mpsc,
    time::{sleep, timeout},
};
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    sync::CancellationToken,
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use self::status::AuthStatus;
use self::{
    command::{SessionStart, arguments, input_line},
    stream::{Parser, Step},
};
use super::{
    AgentAdapter, AgentError, AgentEvent, Env, Login, SessionId, Turn, env_in, make_home,
    run_as_agent, text,
};
use crate::{
    launcher::{
        ChildHandle, Launcher, RunOutput,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    layout::DataLayout,
    wizard::config_store::AgentKind,
};

/// The version that the recordings in `tests/claude` and the tests use.
pub const MINIMUM_VERSION: &str = "2.1.355";

const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// Linux allows 128 KiB for one argument, and the launcher passes all of them in one.
const MAX_INSTRUCTION_BYTES: usize = 64 * 1024;
/// For `--version` and `auth status`, which ask nobody.
const QUICK_LIMIT: Duration = Duration::from_secs(30);
/// For the program to end after its result.
const END_GRACE: Duration = Duration::from_secs(5);
/// For the rest of the error output after the end of the program.
const ERRORS_GRACE: Duration = Duration::from_secs(1);
/// The script ends with this when there is no program.
const NO_PROGRAM: i32 = 3;

/// Fixed settings of the program.
const VARIABLES: [(&str, &str); 12] = [
    // No other version behind our back.
    ("DISABLE_UPDATES", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    // No other tools, and no connectors of the user.
    ("ENABLE_TOOL_SEARCH", "false"),
    ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
    // The API key does not reach the tool server.
    ("CLAUDE_CODE_MCP_ALLOWLIST_ENV", "1"),
    // A tool call that takes long keeps its result.
    ("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS", "0"),
    ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
    // All projects share one working folder, so a memory would leak between them.
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_ARTIFACT", "1"),
    // Clear errors and no long waits.
    ("CLAUDE_CODE_STARTUP_FAILURE_RESULTS", "1"),
    ("CLAUDE_CODE_MAX_RETRIES", "3"),
];

#[derive(Clone, Debug)]
pub struct ClaudeOptions {
    /// Only tests set it, to a server of their own.
    pub api_address: Option<String>,
    pub limits: ResourceLimits,
}

impl Default for ClaudeOptions {
    fn default() -> Self {
        Self {
            api_address: None,
            limits: ResourceLimits::ai_program(),
        }
    }
}

pub struct ClaudeAdapter {
    layout: DataLayout,
    launcher: Launcher,
    options: ClaudeOptions,
}

impl ClaudeAdapter {
    #[must_use]
    pub fn new(layout: DataLayout, launcher: Launcher, options: ClaudeOptions) -> Self {
        Self {
            layout,
            launcher,
            options,
        }
    }

    /// What the program says about its sign-in.
    pub async fn auth_status(&self, login: &Login) -> Result<AuthStatus, AgentError> {
        let spec = self.quick(self.program(), &["auth", "status"], self.env(login)?);
        // It ends with an error when nobody is signed in, and still prints its answer.
        let output = self.output(spec, CancellationToken::new()).await?;
        serde_json::from_slice(&output.stdout)
            .map_err(|_| AgentError::Failed("`auth status` gave no answer".to_owned()))
    }

    fn program(&self) -> PathBuf {
        self.layout.agent_bin_dir().join(AgentKind::Claude.as_str())
    }

    fn env(&self, login: &Login) -> Result<Env, AgentError> {
        let mut env = env_in(&login.home, login.method, login.key.as_ref())?;
        let fixed = VARIABLES.iter().copied();
        let address = self.options.api_address.as_deref();
        env.extend(
            fixed
                .chain(address.map(|address| ("ANTHROPIC_BASE_URL", address)))
                .map(|(name, value)| (name.to_owned(), Zeroizing::new(value.to_owned()))),
        );
        Ok(env)
    }

    fn spec(&self, program: PathBuf, args: Vec<String>, env: Env) -> LaunchSpec {
        LaunchSpec {
            role: Role::Agent,
            program,
            args,
            cwd: self.layout.agent_empty_dir(),
            env,
            limits: self.options.limits.clone(),
        }
    }

    fn quick(&self, program: PathBuf, args: &[&str], env: Env) -> LaunchSpec {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect();
        let mut spec = self.spec(program, args, env);
        spec.limits.wall_time = spec.limits.wall_time.min(QUICK_LIMIT);
        spec
    }

    async fn output(
        &self,
        spec: LaunchSpec,
        stop: CancellationToken,
    ) -> Result<RunOutput, AgentError> {
        let output = self.launcher.run_output(spec, stop).await;
        output.map_err(|error| AgentError::Failed(format!("cannot run the program: {error}")))
    }

    /// The version of the installed program, when it is new enough.
    async fn supported_version(
        &self,
        login: &Login,
        stop: CancellationToken,
    ) -> Result<String, AgentError> {
        let program = text(&self.program());
        let script = format!(r#"test -x "$1" || exit {NO_PROGRAM}; exec "$1" --version"#);
        let spec = self.quick(
            "/bin/sh".into(),
            &["-c", &script, "sh", &program],
            self.env(login)?,
        );
        let output = self.output(spec, stop).await?;
        if output.cancelled {
            return Err(AgentError::Cancelled);
        }
        // Not the same as old: an update would not help.
        if output.timed_out {
            return Err(AgentError::Failed(
                "the program did not say its version".to_owned(),
            ));
        }
        if output.status.and_then(|status| status.code()) == Some(NO_PROGRAM) {
            return Err(AgentError::NotInstalled);
        }
        let printed = String::from_utf8_lossy(&output.stdout);
        let found = status::parse_version(&printed);
        match found {
            Some(version) if Some(version) >= status::parse_version(MINIMUM_VERSION) => {
                Ok(dotted(version))
            }
            _ => Err(AgentError::Outdated {
                found: found.map_or_else(|| "unknown".to_owned(), dotted),
                minimum: MINIMUM_VERSION,
            }),
        }
    }

    async fn status(&self, login: &Login) -> Result<AgentStatus, AgentError> {
        let mut status = AgentStatus {
            agent: AgentKind::Claude.as_str().to_owned(),
            state: AgentState::NotInstalled,
            version: None,
            minimum_version: Some(MINIMUM_VERSION.to_owned()),
            login_method: Some(login.method.as_str().to_owned()),
            login_ends_at: None,
        };
        match self
            .supported_version(login, CancellationToken::new())
            .await
        {
            Ok(version) => status.version = Some(version),
            Err(AgentError::NotInstalled) => return Ok(status),
            Err(AgentError::Outdated { found, .. }) => {
                status.state = AgentState::Outdated;
                status.version = Some(found);
                return Ok(status);
            }
            Err(error) => return Err(error),
        }
        let auth = self.auth_status(login).await?;
        status.state = auth.state(login.method);
        status.login_ends_at = auth.login_ends_at(login.method);
        Ok(status)
    }

    async fn turn(
        &self,
        turn: Turn,
        events: mpsc::Sender<AgentEvent>,
        stop: CancellationToken,
    ) -> Result<TurnDone, AgentError> {
        if turn.instructions.len() > MAX_INSTRUCTION_BYTES {
            return Err(AgentError::Failed(
                "the instructions are too long".to_owned(),
            ));
        }
        let login = &turn.login;
        self.supported_version(login, stop.clone()).await?;
        make_home(&self.launcher, &self.layout, &login.home, login.method).await?;

        let session = match &turn.session {
            Some(session) => SessionStart::Resume(session.clone()),
            None => SessionStart::New(SessionId(Uuid::now_v7().to_string())),
        };
        let mut env = self.env(login)?;
        let tools = turn.tools.as_ref();
        env.extend(tools.iter().flat_map(|server| server.env.iter().cloned()));
        let spec = self.spec(self.program(), arguments(&turn, &session), env);
        if stop.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let mut child = self
            .launcher
            .spawn(spec)
            .map_err(|error| AgentError::Failed(format!("cannot start the program: {error}")))?;

        // Both run beside the reading, so that the program never waits for us.
        let input = child.stdin();
        let line = input_line(&turn.text);
        tokio::spawn(async move {
            if let Some(mut input) = input {
                let _ = input.write_all(line.as_bytes()).await;
                let _ = input.shutdown().await;
            }
        });
        let errors = child.stderr().map(|mut errors| {
            // It can hold data of the chat, so only its length is logged.
            tokio::spawn(async move {
                tokio::io::copy(&mut errors, &mut tokio::io::sink())
                    .await
                    .unwrap_or_default()
            })
        });

        let names = tools.map_or(&[][..], |server| &server.tools);
        let parser = Parser::new(login.method, names);
        let result = read(&mut child, parser, &events, &stop).await;
        let ended = child.kill_tree().await;
        if let Err(AgentError::Failed(_)) = result {
            // A process that left the group can hold the output open for as long as it lives.
            let error_bytes = match errors {
                Some(task) => timeout(ERRORS_GRACE, task).await.ok().and_then(Result::ok),
                None => None,
            };
            let status = ended.map(|status| status.to_string()).unwrap_or_default();
            tracing::warn!(%status, ?error_bytes, "the AI program failed");
        }
        result
    }

    async fn remove_session(&self, login: &Login, session: &SessionId) -> Result<(), AgentError> {
        // It becomes a part of a path.
        let Ok(id) = Uuid::parse_str(&session.0) else {
            return Ok(());
        };
        let config = text(&home::config_dir(&login.home));
        let script = r#"rm -rf "$1"/projects/*/"$2".jsonl "$1"/projects/*/"$2""#;
        let args = vec![config, id.to_string()];
        run_as_agent(&self.launcher, &self.layout, script, args).await
    }
}

/// Reads the output until it ends.
async fn read(
    child: &mut ChildHandle,
    mut parser: Parser,
    events: &mpsc::Sender<AgentEvent>,
    stop: &CancellationToken,
) -> Result<TurnDone, AgentError> {
    let broken = || AgentError::Failed("the output of the program cannot be read".to_owned());
    let output = child.stdout().ok_or_else(broken)?;
    let mut lines = FramedRead::new(output, LinesCodec::new_with_max_length(MAX_LINE_BYTES));
    let mut done = None;
    let mut exited = false;
    loop {
        tokio::select! {
            () = stop.cancelled() => return Err(AgentError::Cancelled),
            line = lines.next() => {
                let Some(line) = line else { break };
                for step in parser.line(line.map_err(|_| broken())?.as_bytes())? {
                    match step {
                        Step::Done(turn) => done = Some(turn),
                        Step::Event(event) => tokio::select! {
                            sent = events.send(event) => sent.map_err(|_| AgentError::Cancelled)?,
                            () = stop.cancelled() => return Err(AgentError::Cancelled),
                        },
                    }
                }
            }
            () = child.exited(), if !exited => {
                exited = true;
                // Others in its group could hold the output open.
                let _ = child.kill_tree().await;
            }
            () = sleep(END_GRACE), if done.is_some() => break,
        }
    }
    done.ok_or_else(|| AgentError::Failed("the program ended without a result".to_owned()))
}

impl AgentAdapter for ClaudeAdapter {
    fn check<'a>(&'a self, login: &'a Login) -> BoxFuture<'a, Result<AgentStatus, AgentError>> {
        Box::pin(self.status(login))
    }

    fn run(
        &self,
        turn: Turn,
        events: mpsc::Sender<AgentEvent>,
        stop: CancellationToken,
    ) -> BoxFuture<'_, Result<TurnDone, AgentError>> {
        Box::pin(self.turn(turn, events, stop))
    }

    fn delete_session<'a>(
        &'a self,
        login: &'a Login,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(self.remove_session(login, session))
    }
}

fn dotted([major, minor, patch]: [u32; 3]) -> String {
    format!("{major}.{minor}.{patch}")
}
