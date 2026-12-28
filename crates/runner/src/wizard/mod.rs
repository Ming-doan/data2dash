//! Interactive and non-interactive setup wizard, AI CLI installer, and runner configuration.

pub mod args;
pub mod azure;
pub mod config_store;
pub mod install_ai;
pub mod pair;
pub mod prompt;

#[cfg(test)]
mod tests;

use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use data2dash_protocol::identity::PairingCode;
use serde::Serialize;
use zeroize::Zeroizing;

use self::{
    args::{Command, DataKind, SuggestAgent, WizardOptions, parse_command, read_secret_source},
    azure::{
        normalize_azure_v1_url, normalize_custom_provider_url, render_codex_provider_toml,
        validate_model_name,
    },
    config_store::{AgentKind, AiConfig, AuthMethod, delete_api_key, load_api_key, store_api_key},
    install_ai::{AiProgramOps, LauncherAiOps},
    pair::{LivePlatformClient, PairOutcomeError, PlatformClient},
    prompt::{PromptIo, TerminalPrompt, prompt_choice, prompt_yes_no},
};
use crate::{
    connect::ServerAddress,
    identity::IdentityFiles,
    launcher::{Launcher, UserSwitch},
    layout::DataLayout,
    secrets::SecretBytes,
};

const DEFAULT_CONTAINER_NAME: &str = "data2dash-runner";
const DEFAULT_VOLUME_NAME: &str = "data2dash-data";
const DEFAULT_DATA_DIR: &str = "/var/lib/data2dash";
const MIN_MEMORY_GB: u32 = 4;

/// Dispatches `wizard`, `setup`, `login`, `config`, and `revoke` subcommands.
pub async fn run_cli(subcommand: &str, raw_args: &[String]) -> Result<(), String> {
    let cmd = parse_command(subcommand, raw_args)?;
    let mut io = TerminalPrompt::new();
    let platform = LivePlatformClient;

    match cmd {
        Command::Wizard(opts) => {
            let server = resolve_server_url(opts.server_url.as_deref())?;
            if opts.plan_json.is_some() || opts.plan_env.is_some() {
                let plan = collect_plan(&opts, &server, false, &mut io)?;
                write_plan_files(&opts, &plan)?;
                return Ok(());
            }

            let (layout, helper) = open_layout()?;
            let already_paired = is_already_paired(&layout)?;
            let mut plan = collect_plan(&opts, &server, already_paired, &mut io)?;
            let preloaded_key =
                read_secret_source(opts.api_key_file.as_ref(), opts.api_key_stdin, "API key")?;
            let launcher = launcher_for(&layout, helper);
            let ai_ops = LauncherAiOps::new(layout.clone(), launcher)?;
            execute_setup(
                &server,
                &layout,
                &mut plan,
                preloaded_key,
                &opts,
                &platform,
                &ai_ops,
                &mut io,
            )
            .await
        }
        Command::Pair(opts) => {
            let server = resolve_server_url(opts.server_url.as_deref())?;
            let (layout, _) = open_layout()?;
            let initial_code = read_pairing_code_flag(&opts)?;
            ensure_paired(&server, &layout, initial_code, &opts, &platform, &mut io).await
        }
        Command::Setup(opts) => {
            let server = resolve_server_url(opts.server_url.as_deref())?;
            let (layout, helper) = open_layout()?;
            let already_paired = is_already_paired(&layout)?;
            let mut plan = plan_from_setup_opts(&opts, already_paired)?;
            let preloaded_key =
                read_secret_source(opts.api_key_file.as_ref(), opts.api_key_stdin, "API key")?;
            let launcher = launcher_for(&layout, helper);
            let ai_ops = LauncherAiOps::new(layout.clone(), launcher)?;
            execute_setup(
                &server,
                &layout,
                &mut plan,
                preloaded_key,
                &opts,
                &platform,
                &ai_ops,
                &mut io,
            )
            .await
        }
        Command::Login {
            options,
            vendor_args,
        } => {
            let (layout, helper) = open_layout()?;
            let launcher = launcher_for(&layout, helper);
            let ai_ops = LauncherAiOps::new(layout.clone(), launcher)?;
            run_login(&layout, &options, &vendor_args, &ai_ops, &mut io).await
        }
        Command::Config { options, show_json } => {
            let (layout, helper) = open_layout()?;
            let launcher = launcher_for(&layout, helper);
            let ai_ops = LauncherAiOps::new(layout.clone(), launcher)?;
            run_config(&layout, &options, show_json, &ai_ops, &mut io).await
        }
        Command::Revoke => {
            let server = resolve_server_url(None)?;
            let (layout, _) = open_layout()?;
            platform.revoke_self(server, layout).await
        }
    }
}

/// Planned setup configuration produced by Steps 1-5.
#[derive(Clone, Debug, Serialize)]
pub struct SetupPlan {
    pub container_name: String,
    pub runner_name: String,
    pub cpus: u32,
    pub memory_gb: u32,
    pub data_kind: &'static str,
    pub data_source: String,
    pub agent: AgentKind,
    pub auth_method: AuthMethod,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairing_code: Option<String>,
}

fn open_layout() -> Result<(DataLayout, Option<PathBuf>), String> {
    let dir = std::env::var("D2D_DATA_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_DATA_DIR.to_owned());
    let helper = std::env::var("D2D_EXEC_HELPER")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from);
    let layout = DataLayout::init(Path::new(&dir), helper.as_deref())
        .map_err(|e| format!("cannot initialize data layout: {e}"))?;
    Ok((layout, helper))
}

fn launcher_for(layout: &DataLayout, helper: Option<PathBuf>) -> Launcher {
    let switch = match helper {
        Some(path) => UserSwitch::Helper(path),
        None => UserSwitch::CurrentUser,
    };
    Launcher::new(layout.clone(), switch)
}

fn resolve_server_url(flag: Option<&str>) -> Result<ServerAddress, String> {
    let raw = flag
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("D2D_SERVER_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .ok_or_else(|| "D2D_SERVER_URL or --server-url is required".to_owned())?;
    ServerAddress::parse(&raw).map_err(|e| e.to_string())
}

fn is_already_paired(layout: &DataLayout) -> Result<bool, String> {
    let files = IdentityFiles::open(layout.root()).map_err(|e| e.to_string())?;
    let identity = files.identity().map_err(|e| e.to_string())?;
    Ok(files
        .runner_id(&identity)
        .map_err(|e| e.to_string())?
        .is_some())
}

fn detect_host_limits(opts: &WizardOptions) -> (u32, u64) {
    let cpus = opts.host_cpus.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| u32::try_from(n.get()).unwrap_or(2))
            .unwrap_or(2)
    });
    let mem_mb = opts
        .host_mem_mb
        .unwrap_or_else(|| read_linux_mem_mb().unwrap_or(8192));
    (cpus.max(1), mem_mb)
}

fn read_linux_mem_mb() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kb / 1024);
        }
    }
    None
}

/// Executes wizard Steps 1 through 5 and returns the validated [`SetupPlan`].
pub fn collect_plan(
    opts: &WizardOptions,
    server: &ServerAddress,
    already_paired: bool,
    io: &mut dyn PromptIo,
) -> Result<SetupPlan, String> {
    if opts.non_interactive {
        return collect_plan_non_interactive(opts, already_paired);
    }

    io.print("");
    io.print("=== Data2Dash Runner Setup Wizard ===");
    io.print(&format!("Platform server: {server}"));

    // Step 1: Pairing code.
    io.print("");
    io.print("Step 1 of 6: Pairing code");
    let has_existing_pairing = already_paired || opts.existing_name.is_some();
    let mut pairing_code = read_pairing_code_flag(opts)?;
    if pairing_code.is_none() {
        if has_existing_pairing
            && prompt_yes_no(
                io,
                "An existing runner setup was found. Keep its pairing?",
                true,
            )?
        {
            io.print("Keeping existing pairing.");
        } else {
            pairing_code = Some(prompt_pairing_code(io)?);
        }
    }

    // Step 2: AI program choice.
    io.print("");
    io.print("Step 2 of 6: Choose AI program");
    if let Some(suggest) = opts.suggest_agent {
        let msg = match suggest {
            SuggestAgent::Claude => {
                "Detected Claude Code on this machine (used as default only; the runner installs its own copy inside the container)."
            }
            SuggestAgent::Codex => {
                "Detected Codex on this machine (used as default only; the runner installs its own copy inside the container)."
            }
            SuggestAgent::Both => {
                "Detected Claude Code and Codex on this machine (used as default only; the runner installs its own copy inside the container)."
            }
        };
        io.print(msg);
    }
    let agent = match opts.agent {
        Some(a) => a,
        None => {
            let default_agent = opts
                .existing_agent
                .or_else(|| opts.suggest_agent.map(SuggestAgent::default_agent))
                .unwrap_or(AgentKind::Claude);
            let default_idx = usize::from(default_agent == AgentKind::Codex);
            let idx = prompt_choice(
                io,
                "Which AI program should this runner use?",
                &["Claude Code", "Codex"],
                default_idx,
            )?;
            if idx == 0 {
                AgentKind::Claude
            } else {
                AgentKind::Codex
            }
        }
    };

    // Step 3: Sign-in method.
    io.print("");
    io.print(&format!("Step 3 of 6: Sign in to {}", agent.label()));
    let (auth_method, provider_url, model) = prompt_auth_method(agent, opts, io)?;

    // Step 4: CPU, memory, and data location.
    io.print("");
    io.print("Step 4 of 6: CPU, memory, and data location");
    let (host_cpus, host_mem_mb) = detect_host_limits(opts);
    let host_mem_gb = u32::try_from((host_mem_mb / 1024).max(1)).unwrap_or(4);
    io.print(&format!(
        "Machine limits: {host_cpus} CPU cores, {:.1} GiB memory",
        host_mem_mb as f64 / 1024.0
    ));
    io.print("Minimum: 2 CPU cores, 4 GB memory. Recommended: 4 CPU cores, 8 GB memory.");

    let cpus = match opts.cpus {
        Some(c) => validate_cpus(c, host_cpus)?,
        None => {
            let default_cpus = opts
                .existing_cpus
                .unwrap_or_else(|| host_cpus.min(4).max(2.min(host_cpus)));
            prompt_cpus(io, default_cpus, host_cpus)?
        }
    };

    let memory_gb = match opts.memory_gb {
        Some(m) => validate_memory(m, host_mem_gb)?,
        None => {
            let default_mem = opts
                .existing_memory
                .unwrap_or_else(|| host_mem_gb.clamp(MIN_MEMORY_GB, 8));
            prompt_memory(io, default_mem, host_mem_gb)?
        }
    };

    let (data_kind, data_source) = if let Some(vol) = &opts.volume {
        (DataKind::Volume, validate_volume_name(vol)?)
    } else if let Some(dir) = &opts.data_dir_host {
        (DataKind::Bind, validate_bind_path(dir)?)
    } else {
        prompt_data_location(opts, io)?
    };

    let container_name = match &opts.container_name {
        Some(n) => validate_container_name(n)?,
        None => {
            let default_name = opts
                .existing_name
                .as_deref()
                .unwrap_or(DEFAULT_CONTAINER_NAME);
            prompt_container_name(io, default_name)?
        }
    };

    // Step 5: Summary.
    let plan = SetupPlan {
        runner_name: container_name.clone(),
        container_name,
        cpus,
        memory_gb,
        data_kind: data_kind.as_str(),
        data_source,
        agent,
        auth_method,
        provider_url,
        model,
        pairing_code,
    };
    print_summary(io, server, &plan);
    if !prompt_yes_no(io, "Proceed with setup?", true)? {
        return Err("setup cancelled by user".to_owned());
    }

    Ok(plan)
}

fn collect_plan_non_interactive(
    opts: &WizardOptions,
    already_paired: bool,
) -> Result<SetupPlan, String> {
    let has_existing_pairing = already_paired || opts.existing_name.is_some();
    let pairing_code = read_pairing_code_flag(opts)?;
    if pairing_code.is_none() && !has_existing_pairing {
        return Err(
            "--pairing-code or --pairing-code-file is required in --non-interactive mode"
                .to_owned(),
        );
    }

    let agent = opts
        .agent
        .or(opts.existing_agent)
        .or_else(|| opts.suggest_agent.map(SuggestAgent::default_agent))
        .ok_or_else(|| {
            "--agent (claude or codex) is required in --non-interactive mode".to_owned()
        })?;

    let auth_method = match &opts.auth_raw {
        Some(raw) => AuthMethod::parse_for_agent(agent, raw)?,
        None => match agent {
            AgentKind::Claude => AuthMethod::AnthropicApiKey,
            AgentKind::Codex => AuthMethod::OpenAiApiKey,
        },
    };
    if auth_method.is_interactive_only() {
        return Err(format!(
            "{} requires an interactive terminal and cannot be used with --non-interactive; \
             use an API key instead",
            auth_method.label()
        ));
    }
    if auth_method.needs_api_key()
        && opts.api_key_file.is_none()
        && !opts.api_key_stdin
        && opts.plan_json.is_none()
        && opts.plan_env.is_none()
        && !opts.skip_verify
    {
        // Note: in --plan mode, install.sh rewrites --api-key-file to --api-key-stdin and feeds it in setup.
        return Err(
            "--api-key-file or --api-key-stdin is required in --non-interactive mode".to_owned(),
        );
    }
    if (opts.plan_json.is_some() || opts.plan_env.is_some())
        && auth_method.needs_api_key()
        && opts.api_key_file.is_none()
        && !opts.api_key_stdin
    {
        return Err(
            "--api-key-file or --api-key-stdin is required in --non-interactive mode".to_owned(),
        );
    }

    let (provider_url, model) = match auth_method {
        AuthMethod::CustomProvider => {
            let raw_url = opts
                .provider_url
                .as_deref()
                .ok_or("--provider-url is required for custom-provider")?;
            let url = normalize_custom_provider_url(raw_url)?;
            let model = validate_model_name(
                opts.model
                    .as_deref()
                    .ok_or("--model is required for custom-provider")?,
                "Model name",
            )?;
            (Some(url), Some(model))
        }
        AuthMethod::AzureOpenAi => {
            let raw_url = opts
                .provider_url
                .as_deref()
                .ok_or("--provider-url is required for azure-openai")?;
            let url = normalize_azure_v1_url(raw_url)?;
            let deployment = validate_model_name(
                opts.model
                    .as_deref()
                    .ok_or("--model (Azure deployment name) is required for azure-openai")?,
                "Azure deployment name",
            )?;
            (Some(url), Some(deployment))
        }
        _ => (None, None),
    };

    let (host_cpus, host_mem_mb) = detect_host_limits(opts);
    let host_mem_gb = u32::try_from((host_mem_mb / 1024).max(1)).unwrap_or(4);
    let cpus = validate_cpus(
        opts.cpus
            .or(opts.existing_cpus)
            .unwrap_or_else(|| host_cpus.min(4).max(2.min(host_cpus))),
        host_cpus,
    )?;
    let memory_gb = validate_memory(
        opts.memory_gb
            .or(opts.existing_memory)
            .unwrap_or_else(|| host_mem_gb.clamp(MIN_MEMORY_GB, 8)),
        host_mem_gb,
    )?;

    let (data_kind, data_source) = if let Some(vol) = &opts.volume {
        (DataKind::Volume, validate_volume_name(vol)?)
    } else if let Some(dir) = &opts.data_dir_host {
        (DataKind::Bind, validate_bind_path(dir)?)
    } else if let (Some(k), Some(s)) = (opts.existing_data_kind, &opts.existing_data_source) {
        (k, s.clone())
    } else {
        (DataKind::Volume, DEFAULT_VOLUME_NAME.to_owned())
    };

    let container_name = validate_container_name(
        opts.container_name
            .as_deref()
            .or(opts.existing_name.as_deref())
            .unwrap_or(DEFAULT_CONTAINER_NAME),
    )?;

    Ok(SetupPlan {
        runner_name: container_name.clone(),
        container_name,
        cpus,
        memory_gb,
        data_kind: data_kind.as_str(),
        data_source,
        agent,
        auth_method,
        provider_url,
        model,
        pairing_code,
    })
}

fn plan_from_setup_opts(opts: &WizardOptions, already_paired: bool) -> Result<SetupPlan, String> {
    let pairing_code = read_pairing_code_flag(opts)?;
    if pairing_code.is_none() && !already_paired && opts.non_interactive {
        return Err("pairing code is required when runner is not yet paired".to_owned());
    }
    let agent = opts
        .agent
        .ok_or_else(|| "--agent is required for setup".to_owned())?;
    let auth_method = match &opts.auth_raw {
        Some(raw) => AuthMethod::parse_for_agent(agent, raw)?,
        None => match agent {
            AgentKind::Claude => AuthMethod::AnthropicApiKey,
            AgentKind::Codex => AuthMethod::OpenAiApiKey,
        },
    };
    let (provider_url, model) = match auth_method {
        AuthMethod::CustomProvider => {
            let url = normalize_custom_provider_url(
                opts.provider_url
                    .as_deref()
                    .ok_or("--provider-url is required")?,
            )?;
            let model = validate_model_name(
                opts.model.as_deref().ok_or("--model is required")?,
                "Model name",
            )?;
            (Some(url), Some(model))
        }
        AuthMethod::AzureOpenAi => {
            let url = normalize_azure_v1_url(
                opts.provider_url
                    .as_deref()
                    .ok_or("--provider-url is required")?,
            )?;
            let model = validate_model_name(
                opts.model.as_deref().ok_or("--model is required")?,
                "Azure deployment name",
            )?;
            (Some(url), Some(model))
        }
        _ => (None, None),
    };
    Ok(SetupPlan {
        container_name: DEFAULT_CONTAINER_NAME.to_owned(),
        runner_name: DEFAULT_CONTAINER_NAME.to_owned(),
        cpus: 2,
        memory_gb: 4,
        data_kind: "volume",
        data_source: DEFAULT_VOLUME_NAME.to_owned(),
        agent,
        auth_method,
        provider_url,
        model,
        pairing_code,
    })
}

/// Step 6: pairs, installs the AI CLI, signs in (with retry loops), and verifies.
#[allow(clippy::too_many_arguments)]
pub async fn execute_setup(
    server: &ServerAddress,
    layout: &DataLayout,
    plan: &mut SetupPlan,
    mut preloaded_key: Option<Zeroizing<String>>,
    opts: &WizardOptions,
    platform: &dyn PlatformClient,
    ai_ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    io.print("");
    io.print("Step 6 of 6: Pair, sign in, and verify");

    // 1. Pair with the platform server if not yet paired, retrying on invalid/expired codes.
    let initial_code = plan.pairing_code.take();
    ensure_paired(server, layout, initial_code, opts, platform, io).await?;

    // 2. Install the AI program into /var/lib/data2dash/agent/bin if not present.
    if !ai_ops.is_installed(plan.agent).await? {
        io.print(&format!(
            "Installing {} inside the container...",
            plan.agent.label()
        ));
        ai_ops.install(plan.agent).await?;
    } else {
        io.print(&format!(
            "{} is already installed in the runner.",
            plan.agent.label()
        ));
    }

    // 3. Sign in and verify in a retry loop so bad keys or expired device/paste codes don't restart.
    sign_in_and_verify_loop(layout, plan, &mut preloaded_key, opts, ai_ops, io).await
}

async fn ensure_paired(
    server: &ServerAddress,
    layout: &DataLayout,
    mut pending_code: Option<String>,
    opts: &WizardOptions,
    platform: &dyn PlatformClient,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    if is_already_paired(layout)? {
        let files = IdentityFiles::open(layout.root()).map_err(|e| e.to_string())?;
        let identity = files.identity().map_err(|e| e.to_string())?;
        io.print(&format!(
            "Runner already paired (fingerprint: {}).",
            identity.public().fingerprint()
        ));
        return Ok(());
    }

    loop {
        let code = match pending_code.take() {
            Some(c) => c,
            None => {
                if opts.non_interactive {
                    return Err("a valid pairing code is required".to_owned());
                }
                prompt_pairing_code(io)?
            }
        };
        io.print("Pairing runner with platform server...");
        match platform
            .pair_once(server.clone(), layout.clone(), code)
            .await
        {
            Ok(success) => {
                io.print(&format!(
                    "Paired! Runner ID: {}  Fingerprint: {}",
                    success.runner_id, success.fingerprint
                ));
                io.print("Check that the Data2Dash app shows the same fingerprint.");
                return Ok(());
            }
            Err(PairOutcomeError::PairingCodeInvalid) => {
                io.print("The pairing code was wrong, already used, or expired.");
                if opts.non_interactive {
                    return Err(PairOutcomeError::PairingCodeInvalid.to_string());
                }
                io.print("Create a new pairing code in the app and enter it below.");
            }
            Err(PairOutcomeError::Other(msg)) => {
                io.print(&format!("Pairing failed: {msg}"));
                if opts.non_interactive || !prompt_yes_no(io, "Retry pairing?", true)? {
                    return Err(msg);
                }
                pending_code = Some(prompt_pairing_code(io)?);
            }
            Err(fatal) => return Err(fatal.to_string()),
        }
    }
}

async fn sign_in_and_verify_loop(
    layout: &DataLayout,
    plan: &mut SetupPlan,
    preloaded_key: &mut Option<Zeroizing<String>>,
    opts: &WizardOptions,
    ai_ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    loop {
        if plan.auth_method.needs_api_key() {
            let key = match preloaded_key.take() {
                Some(k) => k,
                None => {
                    if opts.non_interactive {
                        return Err("API key is required".to_owned());
                    }
                    prompt_nonempty_secret(io, plan.auth_method)?
                }
            };

            store_api_key(&layout.secrets_dir(), plan.auth_method, &key)
                .map_err(|e| format!("cannot store API key: {e}"))?;

            if plan.auth_method == AuthMethod::OpenAiApiKey {
                let bytes = SecretBytes::new(key.as_bytes().to_vec());
                if let Err(err) = ai_ops.run_codex_with_api_key(bytes).await {
                    let _ = delete_api_key(&layout.secrets_dir(), plan.auth_method);
                    io.print(&format!("Failed to save API key to Codex: {err}"));
                    if opts.non_interactive
                        || !prompt_yes_no(io, "Try entering the API key again?", true)?
                    {
                        return Err(err);
                    }
                    continue;
                }
            } else if matches!(
                plan.auth_method,
                AuthMethod::CustomProvider | AuthMethod::AzureOpenAi
            ) {
                let url = plan.provider_url.as_deref().ok_or("provider URL missing")?;
                let model = plan.model.as_deref().ok_or("model name missing")?;
                let toml = match plan.auth_method {
                    AuthMethod::AzureOpenAi => render_codex_provider_toml(
                        "azure",
                        "Azure",
                        url,
                        model,
                        "AZURE_OPENAI_API_KEY",
                    ),
                    _ => render_codex_provider_toml(
                        "custom",
                        "Custom",
                        url,
                        model,
                        "CODEX_PROVIDER_API_KEY",
                    ),
                };
                ai_ops.write_codex_config(toml).await?;
            }
        } else {
            if plan.auth_method == AuthMethod::ChatGptDevice {
                io.print("");
                io.print(
                    "Note: OpenAI marks device code sign-in as beta. Make sure it is enabled \
                     in your ChatGPT security settings (or by your workspace admin).",
                );
            }
            let login_args = match plan.auth_method {
                AuthMethod::ClaudePlan => vec!["--claudeai".to_owned()],
                AuthMethod::AnthropicConsole => vec!["--console".to_owned()],
                AuthMethod::ChatGptDevice => vec!["--device-auth".to_owned()],
                _ => Vec::new(),
            };
            let ok = ai_ops.run_interactive_login(plan.agent, login_args).await?;
            if !ok {
                io.print("Sign-in did not succeed (invalid code or expired device code).");
                if opts.non_interactive || !prompt_yes_no(io, "Try signing in again?", true)? {
                    return Err("interactive sign-in failed".to_owned());
                }
                continue;
            }
        }

        let cfg = AiConfig {
            agent: plan.agent,
            auth_method: plan.auth_method,
            provider_url: plan.provider_url.clone(),
            model: plan.model.clone(),
        };
        cfg.save(layout)?;

        if opts.skip_verify {
            return Ok(());
        }

        io.print(&format!("Verifying {} sign-in...", plan.agent.label()));
        let key_bytes = load_api_key(&layout.secrets_dir(), plan.auth_method)
            .map_err(|e| format!("cannot read stored key: {e}"))?;
        match ai_ops.verify(cfg, key_bytes).await {
            Ok(()) => {
                io.print("Sign-in verified.");
                return Ok(());
            }
            Err(err) => {
                if plan.auth_method.needs_api_key() {
                    let _ = delete_api_key(&layout.secrets_dir(), plan.auth_method);
                }
                io.print(&format!("Verification failed: {err}"));
                if opts.non_interactive || !prompt_yes_no(io, "Try signing in again?", true)? {
                    return Err(err);
                }
                if matches!(
                    plan.auth_method,
                    AuthMethod::CustomProvider | AuthMethod::AzureOpenAi
                ) && prompt_yes_no(io, "Update provider address or model name?", false)?
                {
                    let (url, model) = prompt_provider_details(plan.auth_method, io)?;
                    plan.provider_url = Some(url);
                    plan.model = Some(model);
                }
            }
        }
    }
}

pub async fn run_login(
    layout: &DataLayout,
    opts: &WizardOptions,
    vendor_args: &[String],
    ai_ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let existing = AiConfig::load(layout)?;

    if !vendor_args.is_empty() {
        let agent = opts
            .agent
            .or_else(|| existing.as_ref().map(|c| c.agent))
            .ok_or_else(|| {
                "no AI program configured yet; pass --agent claude or --agent codex".to_owned()
            })?;
        if !ai_ops.is_installed(agent).await? {
            io.print(&format!("Installing {}...", agent.label()));
            ai_ops.install(agent).await?;
        }
        let ok = ai_ops
            .run_interactive_login(agent, vendor_args.to_vec())
            .await?;
        if !ok {
            return Err("vendor login command failed".to_owned());
        }
        let method = existing
            .filter(|c| c.agent == agent)
            .map(|c| c.auth_method)
            .unwrap_or(match agent {
                AgentKind::Claude => AuthMethod::ClaudePlan,
                AgentKind::Codex => AuthMethod::ChatGptDevice,
            });
        let cfg = AiConfig {
            agent,
            auth_method: method,
            provider_url: None,
            model: None,
        };
        cfg.save(layout)?;
        if !opts.skip_verify {
            let key = load_api_key(&layout.secrets_dir(), method)
                .map_err(|e| format!("cannot read stored key: {e}"))?;
            ai_ops.verify(cfg, key).await?;
        }
        io.print("Login updated and verified.");
        return Ok(());
    }

    let agent = match opts.agent {
        Some(a) => a,
        None => {
            if opts.non_interactive {
                existing
                    .as_ref()
                    .map(|c| c.agent)
                    .ok_or("--agent is required in --non-interactive mode")?
            } else {
                let default_idx = usize::from(
                    existing
                        .as_ref()
                        .is_some_and(|c| c.agent == AgentKind::Codex),
                );
                let idx = prompt_choice(
                    io,
                    "Which AI program do you want to sign in to?",
                    &["Claude Code", "Codex"],
                    default_idx,
                )?;
                if idx == 0 {
                    AgentKind::Claude
                } else {
                    AgentKind::Codex
                }
            }
        }
    };

    let (auth_method, provider_url, model) = if opts.non_interactive {
        let m = match &opts.auth_raw {
            Some(raw) => AuthMethod::parse_for_agent(agent, raw)?,
            None => match agent {
                AgentKind::Claude => AuthMethod::AnthropicApiKey,
                AgentKind::Codex => AuthMethod::OpenAiApiKey,
            },
        };
        if m.is_interactive_only() {
            return Err("plan logins require an interactive terminal".to_owned());
        }
        let (url, model) = match m {
            AuthMethod::CustomProvider => (
                Some(normalize_custom_provider_url(
                    opts.provider_url
                        .as_deref()
                        .ok_or("--provider-url is required")?,
                )?),
                Some(validate_model_name(
                    opts.model.as_deref().ok_or("--model is required")?,
                    "Model name",
                )?),
            ),
            AuthMethod::AzureOpenAi => (
                Some(normalize_azure_v1_url(
                    opts.provider_url
                        .as_deref()
                        .ok_or("--provider-url is required")?,
                )?),
                Some(validate_model_name(
                    opts.model.as_deref().ok_or("--model is required")?,
                    "Azure deployment name",
                )?),
            ),
            _ => (None, None),
        };
        (m, url, model)
    } else {
        prompt_auth_method(agent, opts, io)?
    };

    if !ai_ops.is_installed(agent).await? {
        io.print(&format!("Installing {}...", agent.label()));
        ai_ops.install(agent).await?;
    }

    let mut preloaded_key =
        read_secret_source(opts.api_key_file.as_ref(), opts.api_key_stdin, "API key")?;
    let mut plan = SetupPlan {
        container_name: DEFAULT_CONTAINER_NAME.to_owned(),
        runner_name: DEFAULT_CONTAINER_NAME.to_owned(),
        cpus: 2,
        memory_gb: 4,
        data_kind: "volume",
        data_source: DEFAULT_VOLUME_NAME.to_owned(),
        agent,
        auth_method,
        provider_url,
        model,
        pairing_code: None,
    };
    sign_in_and_verify_loop(layout, &mut plan, &mut preloaded_key, opts, ai_ops, io).await
}

pub async fn run_config(
    layout: &DataLayout,
    opts: &WizardOptions,
    show_json: bool,
    ai_ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let mut cfg = AiConfig::load(layout)?.unwrap_or(AiConfig {
        agent: AgentKind::Claude,
        auth_method: AuthMethod::AnthropicApiKey,
        provider_url: None,
        model: None,
    });

    if show_json {
        let json = serde_json::to_string_pretty(&cfg).expect("AiConfig serializes");
        println!("{json}");
        return Ok(());
    }

    let has_changes = opts.agent.is_some()
        || opts.auth_raw.is_some()
        || opts.provider_url.is_some()
        || opts.model.is_some();

    if !has_changes {
        io.print("Current runner AI configuration:");
        io.print(&format!("  Agent:       {}", cfg.agent.label()));
        io.print(&format!("  Sign-in:     {}", cfg.auth_method.label()));
        if let Some(url) = &cfg.provider_url {
            io.print(&format!("  Provider:    {url}"));
        }
        if let Some(model) = &cfg.model {
            io.print(&format!("  Model:       {model}"));
        }
        if opts.non_interactive || !prompt_yes_no(io, "Change configuration?", false)? {
            return Ok(());
        }
        let idx = prompt_choice(
            io,
            "Choose AI program:",
            &["Claude Code", "Codex"],
            usize::from(cfg.agent == AgentKind::Codex),
        )?;
        cfg.agent = if idx == 0 {
            AgentKind::Claude
        } else {
            AgentKind::Codex
        };
        let (method, url, model) = prompt_auth_method(cfg.agent, opts, io)?;
        cfg.auth_method = method;
        cfg.provider_url = url;
        cfg.model = model;
    } else {
        if let Some(agent) = opts.agent {
            cfg.agent = agent;
        }
        if let Some(raw_auth) = &opts.auth_raw {
            cfg.auth_method = AuthMethod::parse_for_agent(cfg.agent, raw_auth)?;
        }
        if let Some(raw_url) = &opts.provider_url {
            cfg.provider_url = Some(match cfg.auth_method {
                AuthMethod::AzureOpenAi => {
                    let normalized = normalize_azure_v1_url(raw_url)?;
                    io.print(&format!("Normalized Azure v1 address: {normalized}"));
                    normalized
                }
                _ => normalize_custom_provider_url(raw_url)?,
            });
        }
        if let Some(raw_model) = &opts.model {
            let label = if cfg.auth_method == AuthMethod::AzureOpenAi {
                "Azure deployment name"
            } else {
                "Model name"
            };
            cfg.model = Some(validate_model_name(raw_model, label)?);
        }
    }

    if matches!(
        cfg.auth_method,
        AuthMethod::CustomProvider | AuthMethod::AzureOpenAi
    ) {
        let url = cfg
            .provider_url
            .as_deref()
            .ok_or("provider URL is required for this auth method")?;
        let model = cfg
            .model
            .as_deref()
            .ok_or("model or deployment name is required for this auth method")?;
        let toml = match cfg.auth_method {
            AuthMethod::AzureOpenAi => {
                render_codex_provider_toml("azure", "Azure", url, model, "AZURE_OPENAI_API_KEY")
            }
            _ => {
                render_codex_provider_toml("custom", "Custom", url, model, "CODEX_PROVIDER_API_KEY")
            }
        };
        ai_ops.write_codex_config(toml).await?;
    }

    cfg.save(layout)?;
    io.print("Configuration saved.");
    Ok(())
}

fn read_pairing_code_flag(opts: &WizardOptions) -> Result<Option<String>, String> {
    if let Some(raw) = &opts.pairing_code {
        let parsed = PairingCode::parse(raw).map_err(|e| e.to_string())?;
        return Ok(Some(parsed.to_string()));
    }
    if let Some(secret) = read_secret_source(
        opts.pairing_code_file.as_ref(),
        opts.pairing_code_stdin,
        "pairing code",
    )? {
        let parsed = PairingCode::parse(secret.as_str()).map_err(|e| e.to_string())?;
        return Ok(Some(parsed.to_string()));
    }
    Ok(None)
}

fn prompt_pairing_code(io: &mut dyn PromptIo) -> Result<String, String> {
    loop {
        let input = io.prompt_line("Enter pairing code (e.g. 7Q2M-0XKD-93TB): ")?;
        match PairingCode::parse(&input) {
            Ok(code) => return Ok(code.to_string()),
            Err(err) => io.print(&format!("Invalid pairing code: {err}. Try again.")),
        }
    }
}

fn prompt_auth_method(
    agent: AgentKind,
    opts: &WizardOptions,
    io: &mut dyn PromptIo,
) -> Result<(AuthMethod, Option<String>, Option<String>), String> {
    let method = match &opts.auth_raw {
        Some(raw) => AuthMethod::parse_for_agent(agent, raw)?,
        None => match agent {
            AgentKind::Claude => {
                let default_idx = match opts.existing_auth {
                    Some(AuthMethod::ClaudePlan) => 0,
                    Some(AuthMethod::AnthropicConsole) => 1,
                    _ => 2,
                };
                let idx = prompt_choice(
                    io,
                    "Choose how to sign in to Claude Code:",
                    &[
                        "Claude plan (claude auth login --claudeai)",
                        "Anthropic Console account (claude auth login --console)",
                        "Anthropic API key (hidden input)",
                    ],
                    default_idx,
                )?;
                match idx {
                    0 => AuthMethod::ClaudePlan,
                    1 => AuthMethod::AnthropicConsole,
                    _ => AuthMethod::AnthropicApiKey,
                }
            }
            AgentKind::Codex => {
                let default_idx = match opts.existing_auth {
                    Some(AuthMethod::ChatGptDevice) => 1,
                    Some(AuthMethod::CustomProvider) => 2,
                    Some(AuthMethod::AzureOpenAi) => 3,
                    _ => 0,
                };
                let idx = prompt_choice(
                    io,
                    "Choose how to sign in to Codex:",
                    &[
                        "OpenAI API key (recommended)",
                        "ChatGPT plan with a device code (beta)",
                        "Another provider (OpenAI Responses API)",
                        "Azure OpenAI (v1 API)",
                    ],
                    default_idx,
                )?;
                match idx {
                    0 => AuthMethod::OpenAiApiKey,
                    1 => AuthMethod::ChatGptDevice,
                    2 => AuthMethod::CustomProvider,
                    _ => AuthMethod::AzureOpenAi,
                }
            }
        },
    };

    let (provider_url, model) = match method {
        AuthMethod::CustomProvider | AuthMethod::AzureOpenAi => {
            let url = match &opts.provider_url {
                Some(raw) => match method {
                    AuthMethod::AzureOpenAi => {
                        let normalized = normalize_azure_v1_url(raw)?;
                        io.print(&format!("Normalized Azure v1 address: {normalized}"));
                        normalized
                    }
                    _ => normalize_custom_provider_url(raw)?,
                },
                None => prompt_provider_url(method, io)?,
            };
            let model = match &opts.model {
                Some(raw) => validate_model_name(
                    raw,
                    if method == AuthMethod::AzureOpenAi {
                        "Azure deployment name"
                    } else {
                        "Model name"
                    },
                )?,
                None => prompt_model_name(method, io)?,
            };
            (Some(url), Some(model))
        }
        _ => (None, None),
    };

    Ok((method, provider_url, model))
}

fn prompt_provider_details(
    method: AuthMethod,
    io: &mut dyn PromptIo,
) -> Result<(String, String), String> {
    let url = prompt_provider_url(method, io)?;
    let model = prompt_model_name(method, io)?;
    Ok((url, model))
}

fn prompt_provider_url(method: AuthMethod, io: &mut dyn PromptIo) -> Result<String, String> {
    loop {
        let prompt_str = match method {
            AuthMethod::AzureOpenAi => {
                "Azure OpenAI resource address (e.g. https://my-res.openai.azure.com): "
            }
            _ => "Provider Responses API base URL (e.g. https://api.example.com/v1): ",
        };
        let raw = io.prompt_line(prompt_str)?;
        let res = match method {
            AuthMethod::AzureOpenAi => normalize_azure_v1_url(&raw),
            _ => normalize_custom_provider_url(&raw),
        };
        match res {
            Ok(normalized) => {
                if method == AuthMethod::AzureOpenAi {
                    io.print(&format!("Using Azure OpenAI v1 address: {normalized}"));
                }
                return Ok(normalized);
            }
            Err(err) => io.print(&err),
        }
    }
}

fn prompt_model_name(method: AuthMethod, io: &mut dyn PromptIo) -> Result<String, String> {
    let (prompt_str, label) = match method {
        AuthMethod::AzureOpenAi => (
            "Azure deployment name (recommended to match the model name): ",
            "Azure deployment name",
        ),
        _ => ("Model name: ", "Model name"),
    };
    loop {
        let raw = io.prompt_line(prompt_str)?;
        match validate_model_name(&raw, label) {
            Ok(m) => return Ok(m),
            Err(err) => io.print(&err),
        }
    }
}

fn prompt_nonempty_secret(
    io: &mut dyn PromptIo,
    method: AuthMethod,
) -> Result<Zeroizing<String>, String> {
    let label = match method {
        AuthMethod::AnthropicApiKey => "Enter Anthropic API key (hidden): ",
        AuthMethod::OpenAiApiKey => "Enter OpenAI API key (hidden): ",
        AuthMethod::AzureOpenAi => "Enter Azure OpenAI API key (hidden): ",
        AuthMethod::CustomProvider => "Enter provider API key (hidden): ",
        _ => "Enter API key (hidden): ",
    };
    loop {
        let raw = io.prompt_secret(label)?;
        let trimmed = Zeroizing::new(raw.trim().to_owned());
        if trimmed.is_empty() {
            io.print("API key cannot be empty.");
            continue;
        }
        return Ok(trimmed);
    }
}

fn validate_cpus(cpus: u32, host_cpus: u32) -> Result<u32, String> {
    if cpus == 0 || cpus > host_cpus {
        return Err(format!(
            "CPU limit must be between 1 and {host_cpus} (available cores)"
        ));
    }
    Ok(cpus)
}

fn validate_memory(memory_gb: u32, host_mem_gb: u32) -> Result<u32, String> {
    let max_gb = host_mem_gb.max(MIN_MEMORY_GB);
    if memory_gb < MIN_MEMORY_GB || memory_gb > max_gb {
        return Err(format!(
            "memory limit must be between {MIN_MEMORY_GB} and {max_gb} GB"
        ));
    }
    Ok(memory_gb)
}

fn prompt_cpus(io: &mut dyn PromptIo, default: u32, host_cpus: u32) -> Result<u32, String> {
    loop {
        let raw = io.prompt_line(&format!("CPU cores [1-{host_cpus}] (default {default}): "))?;
        let trimmed = raw.trim();
        let val = if trimmed.is_empty() {
            default
        } else {
            match trimmed.parse::<u32>() {
                Ok(n) => n,
                Err(_) => {
                    io.print("Enter a whole number of CPU cores.");
                    continue;
                }
            }
        };
        match validate_cpus(val, host_cpus) {
            Ok(v) => return Ok(v),
            Err(err) => io.print(&err),
        }
    }
}

fn prompt_memory(io: &mut dyn PromptIo, default: u32, host_mem_gb: u32) -> Result<u32, String> {
    let max_gb = host_mem_gb.max(MIN_MEMORY_GB);
    loop {
        let raw = io.prompt_line(&format!(
            "Memory in GB [{MIN_MEMORY_GB}-{max_gb}] (default {default}): "
        ))?;
        let trimmed = raw.trim().trim_end_matches(['g', 'G']);
        let val = if trimmed.is_empty() {
            default
        } else {
            match trimmed.parse::<u32>() {
                Ok(n) => n,
                Err(_) => {
                    io.print("Enter memory in whole GB (e.g. 4 or 8).");
                    continue;
                }
            }
        };
        match validate_memory(val, host_mem_gb) {
            Ok(v) => return Ok(v),
            Err(err) => io.print(&err),
        }
    }
}

fn prompt_data_location(
    opts: &WizardOptions,
    io: &mut dyn PromptIo,
) -> Result<(DataKind, String), String> {
    let default_kind = opts.existing_data_kind.unwrap_or(DataKind::Volume);
    let default_idx = usize::from(default_kind == DataKind::Bind);
    let choice = prompt_choice(
        io,
        "Where should runner data (keys, secrets, projects) be stored?",
        &[
            "Named Docker volume (recommended)",
            "Host folder (bind mount)",
        ],
        default_idx,
    )?;
    if choice == 0 {
        let default_vol = opts
            .existing_data_source
            .as_deref()
            .filter(|_| default_kind == DataKind::Volume)
            .unwrap_or(DEFAULT_VOLUME_NAME);
        loop {
            let raw = io.prompt_line(&format!("Docker volume name (default {default_vol}): "))?;
            let val = if raw.trim().is_empty() {
                default_vol.to_owned()
            } else {
                raw
            };
            match validate_volume_name(&val) {
                Ok(v) => return Ok((DataKind::Volume, v)),
                Err(err) => io.print(&err),
            }
        }
    } else {
        loop {
            let prompt = match (&opts.existing_data_source, default_kind) {
                (Some(src), DataKind::Bind) => format!("Host folder path (default {src}): "),
                _ => "Host folder path: ".to_owned(),
            };
            let raw = io.prompt_line(&prompt)?;
            let val = if raw.trim().is_empty() {
                if let (Some(src), DataKind::Bind) = (&opts.existing_data_source, default_kind) {
                    src.clone()
                } else {
                    String::new()
                }
            } else {
                raw
            };
            match validate_bind_path(&val) {
                Ok(p) => return Ok((DataKind::Bind, p)),
                Err(err) => io.print(&err),
            }
        }
    }
}

fn prompt_container_name(io: &mut dyn PromptIo, default: &str) -> Result<String, String> {
    loop {
        let raw = io.prompt_line(&format!("Runner container name (default {default}): "))?;
        let val = if raw.trim().is_empty() {
            default
        } else {
            raw.trim()
        };
        match validate_container_name(val) {
            Ok(name) => return Ok(name),
            Err(err) => io.print(&err),
        }
    }
}

fn validate_container_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if is_safe_docker_name(trimmed) {
        Ok(trimmed.to_owned())
    } else {
        Err("runner name must start with a letter or digit and use only letters, digits, ., _, or -".to_owned())
    }
}

fn validate_volume_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if is_safe_docker_name(trimmed) {
        Ok(trimmed.to_owned())
    } else {
        Err("volume name must start with a letter or digit and use only letters, digits, ., _, or -".to_owned())
    }
}

fn validate_bind_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || trimmed.contains('\0')
    {
        return Err("host folder path is required and cannot contain newlines".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn is_safe_docker_name(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn print_summary(io: &mut dyn PromptIo, server: &ServerAddress, plan: &SetupPlan) {
    io.print("");
    io.print("Step 5 of 6: Summary");
    io.print(&format!("  Server:         {server}"));
    io.print(&format!("  Runner name:    {}", plan.container_name));
    io.print(&format!(
        "  Pairing:        {}",
        if plan.pairing_code.is_some() {
            "new code provided"
        } else {
            "keep existing"
        }
    ));
    io.print(&format!("  AI program:     {}", plan.agent.label()));
    io.print(&format!("  Sign-in method: {}", plan.auth_method.label()));
    if let Some(url) = &plan.provider_url {
        io.print(&format!("  Provider URL:   {url}"));
    }
    if let Some(model) = &plan.model {
        io.print(&format!("  Model:          {model}"));
    }
    io.print(&format!("  CPU limit:      {} cores", plan.cpus));
    io.print(&format!("  Memory limit:   {} GB", plan.memory_gb));
    io.print(&format!(
        "  Data location:  {} ({})",
        plan.data_source, plan.data_kind
    ));
}

fn write_plan_files(opts: &WizardOptions, plan: &SetupPlan) -> Result<(), String> {
    if let Some(path) = &opts.plan_json {
        let json = serde_json::to_string_pretty(plan).expect("SetupPlan serializes");
        write_plan_target(path, json.as_bytes())?;
    }
    if let Some(path) = &opts.plan_env {
        let mut buf = Zeroizing::new(String::new());
        let line = |buf: &mut Zeroizing<String>, key: &str, val: &str| {
            buf.push_str(key);
            buf.push('=');
            buf.push_str(&val.replace(['\n', '\r'], ""));
            buf.push('\n');
        };
        line(&mut buf, "CONTAINER_NAME", &plan.container_name);
        line(&mut buf, "RUNNER_NAME", &plan.runner_name);
        line(&mut buf, "CPUS", &plan.cpus.to_string());
        line(&mut buf, "MEMORY_GB", &plan.memory_gb.to_string());
        line(&mut buf, "DATA_KIND", plan.data_kind);
        line(&mut buf, "DATA_SOURCE", &plan.data_source);
        line(&mut buf, "AGENT", plan.agent.as_str());
        line(&mut buf, "AUTH_METHOD", plan.auth_method.as_str());
        line(
            &mut buf,
            "PROVIDER_URL",
            plan.provider_url.as_deref().unwrap_or(""),
        );
        line(&mut buf, "MODEL", plan.model.as_deref().unwrap_or(""));
        line(
            &mut buf,
            "PAIRING_CODE",
            plan.pairing_code.as_deref().unwrap_or(""),
        );
        write_plan_target(path, buf.as_bytes())?;
    }
    Ok(())
}

fn write_plan_target(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path == Path::new("-") {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(bytes)
            .and_then(|()| stdout.flush())
            .map_err(|e| format!("cannot write plan to stdout: {e}"))?;
        return Ok(());
    }
    write_owner_only(path, bytes)
}

fn write_owner_only(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}
