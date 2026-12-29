//! The setup in the terminal. The installer on the host starts these commands in containers:
//! `wizard` asks and writes a plan, `pair` pairs, `setup` signs the AI program in.

mod agent_check;
pub mod args;
pub mod azure;
pub mod config_store;
pub mod install_ai;
pub mod ops;
pub mod pair;
pub mod plan;
pub mod prompt;
pub mod questions;
pub mod sign_in;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use self::{
    args::{Command, HELP, WizardOptions, parse_command, read_secret_source, wants_help},
    config_store::{AgentKind, AiConfig},
    install_ai::Installer,
    ops::LauncherAiOps,
    pair::{LivePlatformClient, PairOutcomeError, PlatformClient},
    plan::{ask_pairing_code, collect_plan, write_plan},
    prompt::{PromptIo, TerminalPrompt, prompt_yes_no},
    sign_in::{run_config, run_login, run_setup},
};
use crate::{
    connect::ServerAddress,
    identity::IdentityFiles,
    launcher::{Launcher, UserSwitch},
    layout::DataLayout,
};

const DEFAULT_DATA_DIR: &str = "/var/lib/data2dash";

/// Why a command failed. The installer asks for a new code only after [`Failure::Code`].
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Code,
    Other(String),
}

impl Failure {
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Code => 3,
            Self::Other(_) => 1,
        }
    }
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

/// Runs `wizard`, `pair`, `setup`, `login`, `config`, `revoke`, `update-agent` or
/// `agent-check`.
pub async fn run_cli(subcommand: &str, raw_args: &[String]) -> Result<(), Failure> {
    if wants_help(raw_args) {
        println!("{HELP}");
        return Ok(());
    }
    let command = parse_command(subcommand, raw_args)?;
    let mut io = TerminalPrompt::new();
    match command {
        Command::Wizard(opts) => {
            let path = opts.plan.as_ref().ok_or("--plan is required".to_owned())?;
            let server = server_address(opts.server_url.as_deref())?;
            write_plan(path, &collect_plan(&opts, &server, &mut io)?)?;
        }
        Command::Pair(opts) => {
            let server = server_address(opts.server_url.as_deref())?;
            let code = read_secret_source(None, opts.pairing_code_stdin, "pairing code")?;
            let code = code.map(|code| code.as_str().to_owned());
            let (layout, _) = open_layout()?;
            pair(&server, &layout, code, &opts, &LivePlatformClient, &mut io).await?;
        }
        Command::Setup(opts) => {
            let (layout, ops) = open_ops()?;
            run_setup(&layout, &opts, &ops, &mut io).await?;
        }
        Command::Login {
            options,
            vendor_args,
        } => {
            let (layout, ops) = open_ops()?;
            run_login(&layout, &options, &vendor_args, &ops, &mut io).await?;
        }
        Command::Config {
            show_json: true, ..
        } => {
            let (layout, _) = open_layout()?;
            let config = AiConfig::load(&layout)?;
            let json = serde_json::to_string_pretty(&config).expect("the settings are JSON");
            println!("{json}");
        }
        Command::Config { options, .. } => {
            let (layout, ops) = open_ops()?;
            run_config(&layout, &options, &ops, &mut io).await?;
        }
        Command::Revoke => {
            let server = server_address(None)?;
            let (layout, _) = open_layout()?;
            LivePlatformClient.revoke_self(server, layout).await?;
        }
        Command::UpdateAgent => {
            let (layout, launcher) = open_launcher()?;
            io.print(&update_agent(&layout, &launcher).await?);
        }
        Command::AgentCheck { marker } => {
            let (layout, launcher) = open_launcher()?;
            agent_check::run(&layout, &launcher, marker, &mut io).await?;
        }
    }
    Ok(())
}

async fn update_agent(layout: &DataLayout, launcher: &Launcher) -> Result<String, String> {
    Ok(match AiConfig::load(layout)?.map(|config| config.agent) {
        None => "No AI program is set up.".to_owned(),
        Some(AgentKind::Codex) => "Codex is not updated here yet.".to_owned(),
        Some(AgentKind::Claude) => match Installer::new(layout, launcher)?.update_claude().await? {
            Some(version) => format!("Claude Code {version} is installed now."),
            None => "Claude Code is up to date.".to_owned(),
        },
    })
}

fn open_ops() -> Result<(DataLayout, LauncherAiOps), String> {
    let (layout, launcher) = open_launcher()?;
    Ok((layout.clone(), LauncherAiOps::new(layout, launcher)))
}

fn open_launcher() -> Result<(DataLayout, Launcher), String> {
    let (layout, helper) = open_layout()?;
    let switch = helper.map_or(UserSwitch::CurrentUser, UserSwitch::Helper);
    let launcher = Launcher::new(layout.clone(), switch);
    Ok((layout, launcher))
}

fn open_layout() -> Result<(DataLayout, Option<PathBuf>), String> {
    let folder = variable("D2D_DATA_DIR").unwrap_or_else(|| DEFAULT_DATA_DIR.to_owned());
    let helper = variable("D2D_EXEC_HELPER").map(PathBuf::from);
    let layout = DataLayout::init(Path::new(&folder), helper.as_deref())
        .map_err(|error| error.to_string())?;
    Ok((layout, helper))
}

fn server_address(flag: Option<&str>) -> Result<ServerAddress, String> {
    let address = flag
        .map(str::to_owned)
        .or_else(|| variable("D2D_SERVER_URL"))
        .ok_or("--server-url or D2D_SERVER_URL is required")?;
    ServerAddress::parse(&address).map_err(|error| error.to_string())
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Pairs the data folder, unless it is paired already.
pub async fn pair(
    server: &ServerAddress,
    layout: &DataLayout,
    mut code: Option<String>,
    opts: &WizardOptions,
    platform: &dyn PlatformClient,
    io: &mut dyn PromptIo,
) -> Result<(), Failure> {
    if let Some(fingerprint) = paired_fingerprint(layout)? {
        io.print(&format!(
            "This runner is paired. Fingerprint: {fingerprint}"
        ));
        if code.is_some() {
            io.print("The new pairing code was not used. For a new runner, choose another data");
            io.print("location, or run `data2dash stop --prune` first.");
        }
        return Ok(());
    }
    loop {
        let next = match code.take() {
            Some(code) => code,
            None if opts.non_interactive => return Err(Failure::Code),
            None => ask_pairing_code(io)?,
        };
        io.print("Pairing...");
        match platform
            .pair_once(server.clone(), layout.clone(), next.clone())
            .await
        {
            Ok(paired) => {
                io.print(&format!("Paired. Fingerprint: {}", paired.fingerprint));
                io.print("The app must show the same fingerprint for this runner.");
                return Ok(());
            }
            Err(PairOutcomeError::PairingCodeInvalid) => {
                io.print("The pairing code is wrong, was used already, or is too old.");
                io.print("Create a new code in the app.");
                if opts.non_interactive {
                    return Err(Failure::Code);
                }
            }
            Err(PairOutcomeError::Other(reason)) => {
                io.print(&format!("Pairing failed: {reason}"));
                if opts.non_interactive || !prompt_yes_no(io, "Try again?", true)? {
                    return Err(reason.into());
                }
                code = Some(next);
            }
            Err(fatal) => return Err(fatal.to_string().into()),
        }
    }
}

fn paired_fingerprint(layout: &DataLayout) -> Result<Option<String>, String> {
    let files = IdentityFiles::open(layout.root()).map_err(|error| error.to_string())?;
    let identity = files.identity().map_err(|error| error.to_string())?;
    let paired = files
        .runner_id(&identity)
        .map_err(|error| error.to_string())?;
    Ok(paired.map(|_| identity.public().fingerprint()))
}
