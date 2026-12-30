//! Steps 1 to 5: the questions, and the file with the answers for the installer on the host.

use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

use data2dash_protocol::identity::PairingCode;
use zeroize::Zeroizing;

use super::{
    args::{CURRENT, DataKind, SuggestAgent, WizardOptions},
    config_store::{AgentKind, AiConfig, AuthMethod},
    prompt::{PromptIo, prompt_choice, prompt_yes_no},
    questions::{
        DEFAULT_CONTAINER_NAME, DEFAULT_NATIVE_DATA_DIR, DEFAULT_VOLUME_NAME, Machine, ask,
        ask_cpus, ask_memory, ask_method, ask_name, ask_place, check_folder, check_name,
        provider_from_flags,
    },
};
use crate::connect::ServerAddress;

/// The answers.
#[derive(Clone, Debug)]
pub struct SetupPlan {
    pub container_name: String,
    pub cpus: u32,
    pub memory_gb: u32,
    pub data_kind: DataKind,
    pub data_source: String,
    pub agent: AgentKind,
    /// `None` keeps the sign-in that is in the data folder.
    pub sign_in: Option<AiConfig>,
    pub pairing_code: Option<String>,
}

pub fn collect_plan(
    opts: &WizardOptions,
    server: &ServerAddress,
    io: &mut dyn PromptIo,
) -> Result<SetupPlan, String> {
    if opts.non_interactive {
        plan_from_flags(opts)
    } else {
        ask_plan(opts, server, io)
    }
}

fn ask_plan(
    opts: &WizardOptions,
    server: &ServerAddress,
    io: &mut dyn PromptIo,
) -> Result<SetupPlan, String> {
    io.print("");
    io.print(&format!("Data2Dash runner for {server}"));

    heading(io, "Step 1 of 6: Pairing code");
    let pairing_code = if opts.pairing_code_ready {
        io.print("The code was given with the command.");
        None
    } else if opts.existing_name.is_some()
        && prompt_yes_no(io, "This machine has a runner. Keep its pairing?", true)?
    {
        None
    } else {
        io.print("Create a runner in the app. It shows a code that works once, for 10 minutes.");
        Some(ask_pairing_code(io)?)
    };

    heading(io, "Step 2 of 6: AI program");
    let agent = ask_program(opts, io)?;

    heading(io, "Step 3 of 6: Sign-in");
    let sign_in = ask_sign_in(agent, opts, io)?;

    heading(io, "Step 4 of 6: Size and place");
    let machine = Machine::of(opts)?;
    let capacity_subject = if opts.native {
        "This machine has"
    } else {
        "Docker can use"
    };
    io.print(&format!(
        "{capacity_subject} {} CPU cores and {:.1} GB of memory{}.",
        machine.cpus,
        machine.memory_mb as f64 / 1024.0,
        if opts.native { "" } else { " here" }
    ));
    io.print("Recommended: 4 cores and 8 GB. Minimum: 2 cores and 4 GB.");
    let cpus = match opts.cpus {
        Some(cpus) => machine.check_cpus(cpus)?,
        None => {
            let default = opts.existing_cpus.unwrap_or(machine.default_cpus());
            ask_cpus(&machine, default.min(machine.cpus), io)?
        }
    };
    let memory_gb = match opts.memory_gb {
        Some(memory) => machine.check_memory(memory)?,
        None => {
            let default = opts.existing_memory.unwrap_or(machine.default_memory());
            ask_memory(&machine, default.min(machine.max_memory()), io)?
        }
    };
    let (data_kind, data_source) = match place_from_flags(opts)? {
        Some(place) => place,
        None if opts.native => (
            DataKind::Bind,
            opts.existing_data_source
                .as_deref()
                .map(check_folder)
                .transpose()?
                .unwrap_or_else(|| DEFAULT_NATIVE_DATA_DIR.to_owned()),
        ),
        None => ask_place(existing_place(opts), io)?,
    };
    let container_name = match &opts.container_name {
        Some(name) => check_name(name)?,
        None if opts.native => opts
            .existing_name
            .as_deref()
            .map(check_name)
            .transpose()?
            .unwrap_or_else(|| DEFAULT_CONTAINER_NAME.to_owned()),
        None => {
            let default = opts.existing_name.as_deref();
            ask_name(default.unwrap_or(DEFAULT_CONTAINER_NAME), io)?
        }
    };

    let plan = SetupPlan {
        container_name,
        cpus,
        memory_gb,
        data_kind,
        data_source,
        agent,
        sign_in,
        pairing_code,
    };
    heading(io, "Step 5 of 6: Summary");
    print_summary(io, opts, server, &plan);
    if !prompt_yes_no(io, "Set it up like this?", true)? {
        return Err("stopped. Nothing was changed".to_owned());
    }
    Ok(plan)
}

fn heading(io: &mut dyn PromptIo, title: &str) {
    io.print("");
    io.print(title);
}

fn ask_program(opts: &WizardOptions, io: &mut dyn PromptIo) -> Result<AgentKind, String> {
    if let Some(agent) = opts.agent {
        return Ok(agent);
    }
    if let Some(found) = opts.suggest_agent {
        let names = match found {
            SuggestAgent::Claude => "Claude Code is",
            SuggestAgent::Codex => "Codex is",
            SuggestAgent::Both => "Claude Code and Codex are",
        };
        io.print(&format!(
            "{names} on this machine. The runner still gets its own copy and its own sign-in."
        ));
    }
    let agents = [AgentKind::Claude, AgentKind::Codex];
    let default = opts
        .existing_agent
        .or(opts.suggest_agent.map(SuggestAgent::default_agent));
    let chosen = prompt_choice(
        io,
        "Which AI program should the runner use?",
        &agents.map(AgentKind::label),
        usize::from(default == Some(AgentKind::Codex)),
    )?;
    Ok(agents[chosen])
}

fn ask_sign_in(
    agent: AgentKind,
    opts: &WizardOptions,
    io: &mut dyn PromptIo,
) -> Result<Option<AiConfig>, String> {
    if opts.keeps_sign_in() {
        return Ok(None);
    }
    let existing = existing_method(agent, opts);
    if opts.auth_raw.is_none()
        && !opts.api_key_ready
        && let Some(method) = existing
        && prompt_yes_no(io, &format!("Keep the sign-in: {}?", method.label()), true)?
    {
        return Ok(None);
    }
    ask_method(agent, existing, opts, io).map(Some)
}

fn plan_from_flags(opts: &WizardOptions) -> Result<SetupPlan, String> {
    if !opts.pairing_code_ready && opts.existing_name.is_none() {
        return Err("--pairing-code or --pairing-code-file is required".to_owned());
    }
    let agent = opts
        .agent
        .or(opts.existing_agent)
        .or(opts.suggest_agent.map(SuggestAgent::default_agent))
        .ok_or("--agent claude or --agent codex is required")?;
    let keep =
        opts.auth_raw.is_none() && !opts.api_key_ready && existing_method(agent, opts).is_some();
    let sign_in = if keep || opts.keeps_sign_in() {
        None
    } else {
        let method = opts.method(agent)?.unwrap_or(agent.key_method());
        if method.is_interactive_only() {
            return Err(format!(
                "{} needs a person at a terminal. Use a key with --non-interactive",
                method.label()
            ));
        }
        if !opts.api_key_ready {
            return Err("--api-key-file or --api-key-stdin is required".to_owned());
        }
        Some(provider_from_flags(method, opts)?)
    };
    let machine = Machine::of(opts)?;
    let (data_kind, data_source) = match (place_from_flags(opts)?, existing_place(opts)) {
        (Some(place), _) => place,
        (None, Some((kind, source))) => (kind, source.to_owned()),
        (None, None) if opts.native => (DataKind::Bind, DEFAULT_NATIVE_DATA_DIR.to_owned()),
        (None, None) => (DataKind::Volume, DEFAULT_VOLUME_NAME.to_owned()),
    };
    Ok(SetupPlan {
        container_name: check_name(
            opts.container_name
                .as_deref()
                .or(opts.existing_name.as_deref())
                .unwrap_or(DEFAULT_CONTAINER_NAME),
        )?,
        cpus: machine.check_cpus(
            opts.cpus
                .or(opts.existing_cpus)
                .unwrap_or(machine.default_cpus()),
        )?,
        memory_gb: machine.check_memory(
            opts.memory_gb
                .or(opts.existing_memory)
                .unwrap_or(machine.default_memory()),
        )?,
        data_kind,
        data_source,
        agent,
        sign_in,
        pairing_code: None,
    })
}

fn existing_method(agent: AgentKind, opts: &WizardOptions) -> Option<AuthMethod> {
    opts.existing_auth.filter(|method| method.agent() == agent)
}

fn existing_place(opts: &WizardOptions) -> Option<(DataKind, &str)> {
    opts.existing_data_kind
        .zip(opts.existing_data_source.as_deref())
}

fn place_from_flags(opts: &WizardOptions) -> Result<Option<(DataKind, String)>, String> {
    Ok(match (&opts.volume, &opts.data_dir_host) {
        (Some(volume), _) => Some((DataKind::Volume, check_name(volume)?)),
        (None, Some(folder)) => Some((DataKind::Bind, check_folder(folder)?)),
        (None, None) => None,
    })
}

pub fn ask_pairing_code(io: &mut dyn PromptIo) -> Result<String, String> {
    ask(io, "Pairing code, such as 7Q2M-0XKD-93TB: ", |text| {
        PairingCode::parse(text)
            .map(|code| code.to_string())
            .map_err(|error| format!("This is not a pairing code: {error}."))
    })
}

fn print_summary(
    io: &mut dyn PromptIo,
    opts: &WizardOptions,
    server: &ServerAddress,
    plan: &SetupPlan,
) {
    let new_code = plan.pairing_code.is_some() || opts.pairing_code_ready;
    let place = match plan.data_kind {
        DataKind::Volume => "Docker volume",
        DataKind::Bind => "folder",
    };
    let sign_in = plan.sign_in.as_ref();
    let mut rows = vec![("Server", server.to_string())];
    if !opts.native {
        rows.push(("Runner", plan.container_name.clone()));
    }
    rows.extend([
        ("Pairing", if new_code { "new" } else { "kept" }.to_owned()),
        ("AI program", plan.agent.label().to_owned()),
        (
            "Sign-in",
            sign_in
                .map_or("kept", |login| login.auth_method.label())
                .to_owned(),
        ),
    ]);
    if let Some((url, model)) =
        sign_in.and_then(|login| login.provider_url.clone().zip(login.model.clone()))
    {
        rows.push(("Address", url));
        rows.push(("Model", model));
    }
    rows.push((
        "Size",
        format!("{} CPU cores, {} GB of memory", plan.cpus, plan.memory_gb),
    ));
    rows.push((
        "Data",
        if opts.native {
            plan.data_source.clone()
        } else {
            format!("{place} {}", plan.data_source)
        },
    ));
    for (name, value) in rows {
        io.print(&format!("  {name:<11} {value}"));
    }
}

/// Writes the plan as `NAME=value` lines, which a shell and PowerShell can both read. A file,
/// because in a terminal the output of a container and its prompts are one stream.
pub fn write_plan(path: &Path, plan: &SetupPlan) -> Result<(), String> {
    let login = plan.sign_in.as_ref();
    let method = login.map_or(CURRENT, |login| login.auth_method.as_str());
    let optional = |value: Option<&String>| value.cloned().unwrap_or_default();
    let mut text = Zeroizing::new(String::new());
    for (name, value) in [
        ("CONTAINER_NAME", plan.container_name.clone()),
        ("CPUS", plan.cpus.to_string()),
        ("MEMORY_GB", plan.memory_gb.to_string()),
        ("DATA_KIND", plan.data_kind.as_str().to_owned()),
        ("DATA_SOURCE", plan.data_source.clone()),
        ("AGENT", plan.agent.as_str().to_owned()),
        ("AUTH_METHOD", method.to_owned()),
        (
            "PROVIDER_URL",
            optional(login.and_then(|login| login.provider_url.as_ref())),
        ),
        (
            "MODEL",
            optional(login.and_then(|login| login.model.as_ref())),
        ),
        ("PAIRING_CODE", optional(plan.pairing_code.as_ref())),
    ] {
        *text += &format!("{name}={value}\n");
    }
    let failed = |error| format!("cannot write {}: {error}", path.display());
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(failed)
}
