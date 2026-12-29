//! Signs the AI program in. A new sign-in replaces the old one only after it was checked.

use zeroize::Zeroizing;

use super::{
    args::{WizardOptions, read_secret_source},
    config_store::{AgentKind, AiConfig, AuthMethod, load_api_key, store_api_key},
    ops::{AiProgramOps, Slot},
    prompt::{PromptIo, prompt_choice, prompt_yes_no},
    questions::{ask_method, ask_provider, provider_from_flags},
};
use crate::{layout::DataLayout, secrets::SecretBytes};

const KEPT: &str = "The sign-in from before was not changed.";

/// Where the key of a new sign-in comes from.
pub enum Key {
    Ask,
    Given(Zeroizing<String>),
}

/// The sign-in of the installer. `--auth current` keeps the one in the data folder if it works.
pub async fn run_setup(
    layout: &DataLayout,
    opts: &WizardOptions,
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let agent = opts.agent.ok_or("--agent is required")?;
    install_if_missing(agent, ops, io).await?;
    let existing = AiConfig::load(layout)?.filter(|config| config.agent == agent);
    if opts.keeps_sign_in() {
        let problem = match existing {
            Some(config) => match check_current(layout, &config, ops, io).await {
                Ok(()) => return Ok(()),
                Err(error) => error,
            },
            None => format!("there is no sign-in for {} yet", agent.label()),
        };
        io.print(&format!("The current sign-in does not work: {problem}"));
        if opts.non_interactive {
            return Err("sign in again with --auth and a key".to_owned());
        }
        let login = ask_method(agent, None, &WizardOptions::default(), io)?;
        return sign_in(layout, login, Key::Ask, None, opts, ops, io).await;
    }
    let login = login_from_flags(agent, opts)?;
    let key = given_key(opts)?;
    sign_in(layout, login, key, None, opts, ops, io).await
}

/// `data2dash login`. What stands behind `--` goes to the login command of the vendor.
pub async fn run_login(
    layout: &DataLayout,
    opts: &WizardOptions,
    vendor_args: &[String],
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let existing = AiConfig::load(layout)?;
    if !vendor_args.is_empty() {
        let agent = opts
            .agent
            .or(existing.as_ref().map(|config| config.agent))
            .ok_or("add --agent claude or --agent codex, because no AI program is set up yet")?;
        if vendor_args.iter().any(|arg| arg == "--with-api-key") {
            return Err("sign in with a key like this: data2dash login --auth api-key".to_owned());
        }
        install_if_missing(agent, ops, io).await?;
        let before = existing
            .filter(|config| config.agent == agent)
            .map(|config| config.auth_method);
        let method = AuthMethod::from_vendor_args(agent, vendor_args, before);
        let login = AiConfig::without_provider(method);
        return sign_in(layout, login, Key::Ask, Some(vendor_args), opts, ops, io).await;
    }

    let known = existing.as_ref().map(|config| config.agent);
    let agent = match opts.agent {
        Some(agent) => agent,
        None if opts.non_interactive => known.ok_or("--agent is required")?,
        None => ask_agent(known.unwrap_or(AgentKind::Claude), io)?,
    };
    let login = if opts.non_interactive {
        login_from_flags(agent, opts)?
    } else {
        ask_method(agent, existing.map(|config| config.auth_method), opts, io)?
    };
    install_if_missing(agent, ops, io).await?;
    let key = given_key(opts)?;
    sign_in(layout, login, key, None, opts, ops, io).await
}

/// `data2dash config`. A change goes through the same sign-in and check as `login`.
pub async fn run_config(
    layout: &DataLayout,
    opts: &WizardOptions,
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let existing = AiConfig::load(layout)?;
    if !opts.changes_sign_in() {
        let Some(config) = &existing else {
            io.print("No AI program is set up yet. Run: data2dash login");
            return Ok(());
        };
        io.print(&format!("AI program: {}", config.agent.label()));
        io.print(&format!("Sign-in:    {}", config.auth_method.label()));
        if let (Some(url), Some(model)) = (&config.provider_url, &config.model) {
            io.print(&format!("Address:    {url}"));
            io.print(&format!("Model:      {model}"));
        }
        if opts.non_interactive || !prompt_yes_no(io, "Change it?", false)? {
            return Ok(());
        }
        return run_login(layout, opts, &[], ops, io).await;
    }

    // Only the flags are new. The rest stays, as long as it belongs to the same method.
    let agent = opts
        .agent
        .or(existing.as_ref().map(|config| config.agent))
        .ok_or("--agent is required, because no AI program is set up yet")?;
    let existing = existing.filter(|config| config.agent == agent);
    let mut merged = opts.clone();
    if let Some(config) = &existing {
        let method = merged
            .auth_raw
            .get_or_insert_with(|| config.auth_method.as_str().to_owned());
        if AuthMethod::parse_for_agent(agent, method)? == config.auth_method {
            merged.provider_url = merged.provider_url.or(config.provider_url.clone());
            merged.model = merged.model.or(config.model.clone());
        }
    }
    let login = if opts.non_interactive {
        login_from_flags(agent, &merged)?
    } else {
        ask_method(agent, None, &merged, io)?
    };
    install_if_missing(agent, ops, io).await?;

    // The stored key goes only to the address that it was entered for.
    let stored = match &existing {
        Some(config)
            if config.auth_method == login.auth_method
                && config.provider_url == login.provider_url =>
        {
            load_api_key(&layout.secrets_dir(), login.auth_method)
                .map_err(|error| format!("cannot read the stored key: {error}"))?
        }
        _ => None,
    };
    let key = match (given_key(opts)?, stored) {
        (Key::Ask, Some(stored)) => {
            let text = std::str::from_utf8(stored.as_bytes())
                .map_err(|_| "the stored key is damaged".to_owned())?;
            Key::Given(Zeroizing::new(text.to_owned()))
        }
        (key, _) => key,
    };
    sign_in(layout, login, key, None, opts, ops, io).await
}

/// Signs in and checks it, again and again until it works or the user gives up. Only then the
/// key, the login files and the settings replace the ones from before.
pub async fn sign_in(
    layout: &DataLayout,
    mut login: AiConfig,
    mut key: Key,
    vendor_args: Option<&[String]>,
    opts: &WizardOptions,
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let method = login.auth_method;
    if opts.non_interactive && method.is_interactive_only() {
        return Err(format!(
            "{} needs a person at a terminal. Use a key with --non-interactive.",
            method.label()
        ));
    }
    loop {
        let secret = if method.needs_api_key() {
            match std::mem::replace(&mut key, Key::Ask) {
                Key::Given(secret) => Some(secret),
                Key::Ask if opts.non_interactive => {
                    return Err("--api-key-file or --api-key-stdin is required".to_owned());
                }
                Key::Ask => Some(ask_key(method, io)?),
            }
        } else {
            None
        };
        let tried = try_draft(&login, secret.as_deref(), vendor_args, ops, io).await;
        let Err(error) = tried else {
            if let Some(secret) = &secret {
                store_api_key(&layout.secrets_dir(), method, secret)
                    .map_err(|error| format!("cannot store the key: {error}"))?;
            }
            ops.keep(method).await?;
            login.save(layout)?;
            io.print(&format!(
                "{} is signed in and answers.",
                login.agent.label()
            ));
            return Ok(());
        };

        // The program could repeat the key in its message.
        let error = match &secret {
            Some(secret) => error.replace(secret.as_str(), "[key]"),
            None => error,
        };
        ops.discard(method).await?;
        io.print(&format!("Sign-in failed: {error}"));
        if AiConfig::load(layout)?.is_some() {
            io.print(KEPT);
        }
        if opts.non_interactive || !prompt_yes_no(io, "Try again?", true)? {
            return Err(format!("{} is not signed in", login.agent.label()));
        }
        if method.has_provider()
            && prompt_yes_no(io, "Change the address or the model name first?", false)?
        {
            login = ask_provider(method, &WizardOptions::default(), io)?;
        }
    }
}

async fn try_draft(
    login: &AiConfig,
    key: Option<&String>,
    vendor_args: Option<&[String]>,
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    let method = login.auth_method;
    let secret = || key.map(|key| SecretBytes::new(key.as_bytes().to_vec()));
    ops.begin(login.clone()).await?;
    if method == AuthMethod::OpenAiApiKey
        && let Some(secret) = secret()
    {
        ops.codex_key_login(secret).await?;
    }
    if !method.needs_api_key() {
        let own = method.login_args().map(str::to_owned);
        let args = vendor_args.map_or_else(|| own.into_iter().collect(), <[String]>::to_vec);
        if method == AuthMethod::ChatGptDevice {
            io.print("");
            io.print("OpenAI calls the sign-in with a device code beta.");
            io.print("First switch it on in the security settings of ChatGPT.");
            io.print("In a workspace, the admin has to allow it.");
        }
        if !ops.vendor_login(method, args).await? {
            return Err("the code was wrong or too old, or the sign-in was stopped".to_owned());
        }
    }
    io.print(&format!("Checking {}...", login.agent.label()));
    ops.check(Slot::Draft, login.clone(), secret()).await
}

async fn check_current(
    layout: &DataLayout,
    config: &AiConfig,
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    io.print(&format!(
        "Checking the current sign-in of {}...",
        config.agent.label()
    ));
    let key = load_api_key(&layout.secrets_dir(), config.auth_method)
        .map_err(|error| format!("cannot read the stored key: {error}"))?;
    ops.check(Slot::Current, config.clone(), key).await?;
    io.print("The current sign-in works.");
    Ok(())
}

async fn install_if_missing(
    agent: AgentKind,
    ops: &dyn AiProgramOps,
    io: &mut dyn PromptIo,
) -> Result<(), String> {
    if ops.is_installed(agent).await? {
        return Ok(());
    }
    io.print(&format!(
        "Installing {} for the runner. This loads a few hundred MB...",
        agent.label()
    ));
    ops.install(agent).await
}

fn login_from_flags(agent: AgentKind, opts: &WizardOptions) -> Result<AiConfig, String> {
    let method = opts.method(agent)?.unwrap_or(agent.key_method());
    provider_from_flags(method, opts)
}

fn given_key(opts: &WizardOptions) -> Result<Key, String> {
    let secret = read_secret_source(opts.api_key_file.as_ref(), opts.api_key_stdin, "API key")?;
    Ok(secret.map_or(Key::Ask, Key::Given))
}

fn ask_agent(default: AgentKind, io: &mut dyn PromptIo) -> Result<AgentKind, String> {
    let agents = [AgentKind::Claude, AgentKind::Codex];
    let default = usize::from(default == AgentKind::Codex);
    let chosen = prompt_choice(
        io,
        "Which AI program?",
        &agents.map(AgentKind::label),
        default,
    )?;
    Ok(agents[chosen])
}

fn ask_key(method: AuthMethod, io: &mut dyn PromptIo) -> Result<Zeroizing<String>, String> {
    let prompt = format!("{} (the input stays hidden): ", method.key_label());
    loop {
        let key = io.prompt_secret(&prompt)?;
        let key = Zeroizing::new(key.trim().to_owned());
        if !key.is_empty() {
            return Ok(key);
        }
        io.print("The key is empty.");
    }
}
