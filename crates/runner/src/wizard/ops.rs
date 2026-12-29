//! What the wizard does with the AI programs. Each sign-in is tried in a draft home first.

use std::{path::PathBuf, time::Duration};

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::{
    azure::render_codex_config,
    config_store::{AgentKind, AiConfig, AuthMethod},
    install_ai::Installer,
};
use crate::{
    agents::{
        self, AgentAdapter, Env, Login, claude::ClaudeAdapter, claude::ClaudeOptions, draft_home,
        env_in, login_home,
    },
    launcher::{
        Launcher, RunOutput,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    layout::DataLayout,
    secrets::SecretBytes,
};

/// Which login a check uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The one that the runner works with.
    Current,
    /// The one that is being tried.
    Draft,
}

pub trait AiProgramOps: Send + Sync {
    fn is_installed(&self, agent: AgentKind) -> BoxFuture<'_, Result<bool, String>>;
    fn install(&self, agent: AgentKind) -> BoxFuture<'_, Result<(), String>>;
    /// Starts an empty draft with the settings of `login`. The current login stays as it is.
    fn begin(&self, login: AiConfig) -> BoxFuture<'_, Result<(), String>>;
    /// Gives the terminal to the vendor's own login command. `false` when it did not sign in.
    fn vendor_login(
        &self,
        method: AuthMethod,
        args: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, String>>;
    /// Hands an OpenAI key to Codex, on its standard input.
    fn codex_key_login(&self, key: SecretBytes) -> BoxFuture<'_, Result<(), String>>;
    /// Asks the program for its login and sends one short message.
    fn check(
        &self,
        slot: Slot,
        login: AiConfig,
        key: Option<SecretBytes>,
    ) -> BoxFuture<'_, Result<(), String>>;
    /// The draft becomes the current login.
    fn keep(&self, method: AuthMethod) -> BoxFuture<'_, Result<(), String>>;
    fn discard(&self, method: AuthMethod) -> BoxFuture<'_, Result<(), String>>;
}

/// The real programs, started as the `agent` user.
pub struct LauncherAiOps {
    layout: DataLayout,
    launcher: Launcher,
}

impl LauncherAiOps {
    #[must_use]
    pub fn new(layout: DataLayout, launcher: Launcher) -> Self {
        Self { layout, launcher }
    }

    fn program(&self, agent: AgentKind) -> PathBuf {
        self.layout.agent_bin_dir().join(agent.as_str())
    }

    /// The same program, in the same way, as for a chat.
    async fn check_claude(&self, login: Login) -> Result<(), String> {
        let adapter = ClaudeAdapter::new(
            self.layout.clone(),
            self.launcher.clone(),
            ClaudeOptions::default(),
        );
        agents::signed_in(&adapter, &login).await?;
        let leftover = Login::without_key(login.method, login.home.clone());
        let (reply, result) = agents::ask(&adapter, login, None, "Reply with OK").await;
        if let Some(session) = reply.session {
            // The answer of the check counts, not the file that it leaves.
            let _ = adapter.delete_session(&leftover, &session).await;
        }
        result.map_err(|error| format!("the test message failed: {error}"))
    }

    fn draft_env(&self, method: AuthMethod, key: Option<&SecretBytes>) -> Result<Env, String> {
        env_in(&draft_home(&self.layout, method), method, key).map_err(|error| error.to_string())
    }

    fn spec(&self, program: PathBuf, args: &[&str], env: Env, wall_time: Duration) -> LaunchSpec {
        LaunchSpec {
            role: Role::Agent,
            program,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: self.layout.agent_empty_dir(),
            env,
            limits: ResourceLimits {
                wall_time,
                cpu_seconds: wall_time.as_secs(),
                // The programs reserve far more address space than they use.
                memory_bytes: None,
                ..ResourceLimits::agent_default()
            },
        }
    }

    async fn run(&self, spec: LaunchSpec, stdin: Option<&[u8]>) -> Result<(), String> {
        let stop = CancellationToken::new();
        let output = match stdin {
            Some(bytes) => self.launcher.run_with_stdin(spec, bytes, stop).await,
            None => self.launcher.run_output(spec, stop).await,
        };
        success(output.map_err(|error| format!("cannot run the program: {error}"))?)
    }
}

/// The reason of a failure is in the last lines that the program printed.
pub(super) fn success(output: RunOutput) -> Result<(), String> {
    if output.timed_out {
        return Err("it took too long".to_owned());
    }
    let Some(status) = output.status else {
        return Err("it was stopped".to_owned());
    };
    if status.success() {
        return Ok(());
    }
    let printed = [&output.stderr, &output.stdout]
        .map(|bytes| last_lines(&String::from_utf8_lossy(bytes)))
        .into_iter()
        .find(|text| !text.is_empty());
    Err(printed.unwrap_or_else(|| status.to_string()))
}

fn last_lines(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.retain(|line| !line.is_empty());
    lines.dedup();
    lines[lines.len().saturating_sub(3)..].join("\n")
}

impl AiProgramOps for LauncherAiOps {
    fn is_installed(&self, agent: AgentKind) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move {
            let program = self.program(agent).display().to_string();
            let test = self.spec(
                "/bin/sh".into(),
                &["-c", r#"test -x "$1""#, "sh", &program],
                Vec::new(),
                Duration::from_secs(10),
            );
            Ok(self.run(test, None).await.is_ok())
        })
    }

    fn install(&self, agent: AgentKind) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let installer = Installer::new(&self.layout, &self.launcher)?;
            match agent {
                AgentKind::Claude => installer.install_claude(None).await,
                AgentKind::Codex => installer.install_codex().await,
            }
        })
    }

    fn begin(&self, login: AiConfig) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let config = render_codex_config(&login)?;
            let method = login.auth_method;
            agents::new_draft(&self.launcher, &self.layout, method)
                .await
                .map_err(|error| error.to_string())?;
            let Some(config) = config else {
                return Ok(());
            };
            let write = LaunchSpec {
                limits: ResourceLimits::own_script(),
                ..self.spec(
                    "/bin/sh".into(),
                    &["-euc", r#"cat > "$CODEX_HOME/config.toml""#],
                    self.draft_env(method, None)?,
                    Duration::from_secs(30),
                )
            };
            self.run(write, Some(config.as_bytes())).await
        })
    }

    fn vendor_login(
        &self,
        method: AuthMethod,
        args: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move {
            let mut all: Vec<&str> = match method.agent() {
                AgentKind::Claude => vec!["auth", "login"],
                AgentKind::Codex => vec!["login"],
            };
            all.extend(args.iter().map(String::as_str));
            let login = self.spec(
                self.program(method.agent()),
                &all,
                self.draft_env(method, None)?,
                Duration::from_secs(900),
            );
            let status = self
                .launcher
                .run_interactive(login)
                .await
                .map_err(|error| format!("cannot run the login command: {error}"))?;
            Ok(status.success())
        })
    }

    fn codex_key_login(&self, key: SecretBytes) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let login = self.spec(
                self.program(AgentKind::Codex),
                &["login", "--with-api-key"],
                self.draft_env(AuthMethod::OpenAiApiKey, None)?,
                Duration::from_secs(30),
            );
            self.run(login, Some(key.as_bytes()))
                .await
                .map_err(|error| format!("Codex did not take the key: {error}"))
        })
    }

    fn check(
        &self,
        slot: Slot,
        login: AiConfig,
        key: Option<SecretBytes>,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let method = login.auth_method;
            let home = match slot {
                Slot::Current => login_home(&self.layout, method),
                Slot::Draft => draft_home(&self.layout, method),
            };
            if method.agent() == AgentKind::Claude {
                let login = Login {
                    method,
                    home,
                    key,
                    provider_url: login.provider_url,
                    model: login.model,
                };
                return self.check_claude(login).await;
            }
            let env = env_in(&home, method, key.as_ref()).map_err(|error| error.to_string())?;
            let program = self.program(method.agent());
            let status: &[&str] = &["login", "status"];
            let message: &[&str] = &[
                "exec",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "Reply with OK",
            ];
            // Codex knows no login for another provider. Its key is only in the environment.
            if !method.has_provider() {
                let status = self.spec(
                    program.clone(),
                    status,
                    env.clone(),
                    Duration::from_secs(30),
                );
                self.run(status, None)
                    .await
                    .map_err(|error| format!("the program is not signed in: {error}"))?;
            }
            let message = self.spec(program, message, env, Duration::from_secs(120));
            self.run(message, None)
                .await
                .map_err(|error| format!("the test message failed: {error}"))
        })
    }

    fn keep(&self, method: AuthMethod) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            agents::keep_draft(&self.launcher, &self.layout, method)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn discard(&self, method: AuthMethod) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            agents::drop_draft(&self.launcher, &self.layout, method)
                .await
                .map_err(|error| error.to_string())
        })
    }
}
