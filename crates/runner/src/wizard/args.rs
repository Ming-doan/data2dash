//! The commands of the wizard and their options.

use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
};

use zeroize::Zeroizing;

use super::config_store::{AgentKind, AuthMethod};

/// `--auth current` keeps the sign-in that is in the data folder.
pub const CURRENT: &str = "current";

pub const HELP: &str = "\
Options for the AI program, its sign-in and its model:

  --agent claude|codex   The AI program
  --auth METHOD          For claude: api-key, claude-plan, anthropic-console
                         For codex: api-key, azure-openai, custom-provider, chatgpt-device
  --provider-url URL     Address, for custom-provider and azure-openai
  --model NAME           Model or Azure deployment, for custom-provider and azure-openai
  --api-key-stdin        Reads the key from standard input
  --non-interactive      Asks nothing

An option after `--` goes to the login command of the vendor: data2dash login -- --sso";

/// What stands behind `--` belongs to the vendor, also a `--help`.
#[must_use]
pub fn wants_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--help" || arg == "-h")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestAgent {
    Claude,
    Codex,
    Both,
}

impl SuggestAgent {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "both" => Ok(Self::Both),
            _ => Err(format!("invalid --suggest-agent value {value:?}")),
        }
    }

    #[must_use]
    pub const fn default_agent(self) -> AgentKind {
        match self {
            Self::Codex => AgentKind::Codex,
            Self::Claude | Self::Both => AgentKind::Claude,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataKind {
    Volume,
    Bind,
}

impl DataKind {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "volume" => Ok(Self::Volume),
            "bind" => Ok(Self::Bind),
            _ => Err(format!("invalid data kind {value:?}")),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Volume => "volume",
            Self::Bind => "bind",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WizardOptions {
    pub native: bool,
    pub non_interactive: bool,
    pub plan: Option<PathBuf>,
    pub server_url: Option<String>,
    /// The installer has the code already and passes it to `pair`.
    pub pairing_code_ready: bool,
    pub pairing_code_stdin: bool,
    pub agent: Option<AgentKind>,
    pub auth_raw: Option<String>,
    pub api_key_file: Option<PathBuf>,
    pub api_key_stdin: bool,
    /// The installer has a key already and passes it to `setup`.
    pub api_key_ready: bool,
    pub provider_url: Option<String>,
    pub model: Option<String>,
    pub cpus: Option<u32>,
    pub memory_gb: Option<u32>,
    pub volume: Option<String>,
    pub data_dir_host: Option<String>,
    pub container_name: Option<String>,
    pub suggest_agent: Option<SuggestAgent>,
    pub host_cpus: Option<u32>,
    pub host_mem_mb: Option<u64>,
    pub existing_name: Option<String>,
    pub existing_cpus: Option<u32>,
    pub existing_memory: Option<u32>,
    pub existing_data_kind: Option<DataKind>,
    pub existing_data_source: Option<String>,
    pub existing_agent: Option<AgentKind>,
    pub existing_auth: Option<AuthMethod>,
}

impl WizardOptions {
    #[must_use]
    pub fn keeps_sign_in(&self) -> bool {
        self.auth_raw.as_deref() == Some(CURRENT)
    }

    #[must_use]
    pub fn changes_sign_in(&self) -> bool {
        self.agent.is_some()
            || self.auth_raw.is_some()
            || self.provider_url.is_some()
            || self.model.is_some()
            || self.api_key_file.is_some()
            || self.api_key_stdin
    }

    /// The method that `--auth` names.
    pub fn method(&self, agent: AgentKind) -> Result<Option<AuthMethod>, String> {
        self.auth_raw
            .as_deref()
            .map(|name| AuthMethod::parse_for_agent(agent, name))
            .transpose()
    }
}

#[derive(Clone, Debug)]
pub enum Command {
    Wizard(WizardOptions),
    Pair(WizardOptions),
    Setup(WizardOptions),
    Login {
        options: WizardOptions,
        vendor_args: Vec<String>,
    },
    Config {
        options: WizardOptions,
        show_json: bool,
    },
    Revoke,
    UpdateAgent,
    AgentCheck {
        marker: bool,
    },
}

pub fn parse_command(subcommand: &str, args: &[String]) -> Result<Command, String> {
    match subcommand {
        "wizard" => Ok(Command::Wizard(parse_wizard_args(args, false)?.0)),
        "pair" => Ok(Command::Pair(parse_wizard_args(args, false)?.0)),
        "setup" => Ok(Command::Setup(parse_wizard_args(args, false)?.0)),
        "login" => {
            let (options, vendor_args) = parse_wizard_args(args, true)?;
            Ok(Command::Login {
                options,
                vendor_args,
            })
        }
        "config" => {
            let mut show_json = false;
            let mut filtered = Vec::with_capacity(args.len());
            for a in args {
                if a == "--json" {
                    show_json = true;
                } else {
                    filtered.push(a.clone());
                }
            }
            let (options, _) = parse_wizard_args(&filtered, false)?;
            Ok(Command::Config { options, show_json })
        }
        "revoke" => {
            if !args.is_empty() {
                return Err("`revoke` takes no arguments".to_owned());
            }
            Ok(Command::Revoke)
        }
        "update-agent" => {
            if !args.is_empty() {
                return Err("`update-agent` takes no arguments".to_owned());
            }
            Ok(Command::UpdateAgent)
        }
        "agent-check" => match args {
            [] => Ok(Command::AgentCheck { marker: false }),
            [only] if only == "--marker" => Ok(Command::AgentCheck { marker: true }),
            _ => Err("`agent-check` takes only `--marker`".to_owned()),
        },
        _ => Err(format!("unknown subcommand {subcommand:?}")),
    }
}

fn parse_wizard_args(
    args: &[String],
    allow_vendor_passthrough: bool,
) -> Result<(WizardOptions, Vec<String>), String> {
    let mut opts = WizardOptions::default();
    let mut vendor_args = Vec::new();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            if !allow_vendor_passthrough {
                return Err("unexpected `--` separator".to_owned());
            }
            vendor_args.extend(args[i + 1..].iter().cloned());
            break;
        }
        if arg == "--api-key" || arg.starts_with("--api-key=") {
            return Err(
                "never pass an API key on the command line. Use interactive hidden input, \
                 --api-key-file, or --api-key-stdin."
                    .to_owned(),
            );
        }

        let (flag, inline_val) = match arg.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (arg.as_str(), None),
        };

        let next_val =
            |i: &mut usize, inline: Option<&str>, name: &str| -> Result<String, String> {
                if let Some(v) = inline {
                    return Ok(v.to_owned());
                }
                *i += 1;
                args.get(*i)
                    .cloned()
                    .ok_or_else(|| format!("{name} requires a value"))
            };

        match flag {
            "--native" => opts.native = true,
            "--non-interactive" => opts.non_interactive = true,
            "--api-key-stdin" => opts.api_key_stdin = true,
            "--pairing-code-stdin" => opts.pairing_code_stdin = true,
            "--pairing-code-ready" => opts.pairing_code_ready = true,
            "--api-key-ready" => opts.api_key_ready = true,
            "--plan" => opts.plan = Some(PathBuf::from(next_val(&mut i, inline_val, flag)?)),
            "--server-url" => opts.server_url = Some(next_val(&mut i, inline_val, flag)?),
            "--agent" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.agent = Some(AgentKind::parse(&v)?);
            }
            "--auth" => opts.auth_raw = Some(next_val(&mut i, inline_val, flag)?),
            "--api-key-file" => {
                opts.api_key_file = Some(PathBuf::from(next_val(&mut i, inline_val, flag)?));
            }
            "--provider-url" => opts.provider_url = Some(next_val(&mut i, inline_val, flag)?),
            "--model" => opts.model = Some(next_val(&mut i, inline_val, flag)?),
            "--cpus" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.cpus = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("invalid --cpus value {v:?}"))?,
                );
            }
            "--memory" => {
                let v = next_val(&mut i, inline_val, flag)?;
                let stripped = v.trim().trim_end_matches(['g', 'G']);
                opts.memory_gb = Some(
                    stripped
                        .parse::<u32>()
                        .map_err(|_| format!("invalid --memory value {v:?}"))?,
                );
            }
            "--volume" => opts.volume = Some(next_val(&mut i, inline_val, flag)?),
            "--data-dir" => opts.data_dir_host = Some(next_val(&mut i, inline_val, flag)?),
            "--name" => opts.container_name = Some(next_val(&mut i, inline_val, flag)?),
            "--suggest-agent" => {
                let v = next_val(&mut i, inline_val, flag)?;
                if !v.trim().is_empty() {
                    opts.suggest_agent = Some(SuggestAgent::parse(&v)?);
                }
            }
            "--host-cpus" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.host_cpus = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("invalid --host-cpus value {v:?}"))?,
                );
            }
            "--host-mem-mb" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.host_mem_mb = Some(
                    v.parse::<u64>()
                        .map_err(|_| format!("invalid --host-mem-mb value {v:?}"))?,
                );
            }
            "--existing-name" => opts.existing_name = Some(next_val(&mut i, inline_val, flag)?),
            "--existing-cpus" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.existing_cpus = v.parse::<u32>().ok();
            }
            "--existing-memory" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.existing_memory = v.parse::<u32>().ok();
            }
            "--existing-data-kind" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.existing_data_kind = DataKind::parse(&v).ok();
            }
            "--existing-data-source" => {
                opts.existing_data_source = Some(next_val(&mut i, inline_val, flag)?);
            }
            "--existing-agent" => {
                let v = next_val(&mut i, inline_val, flag)?;
                opts.existing_agent = AgentKind::parse(&v).ok();
            }
            "--existing-auth" => {
                let v = next_val(&mut i, inline_val, flag)?;
                if let Some(agent) = opts.existing_agent {
                    opts.existing_auth = AuthMethod::parse_for_agent(agent, &v).ok();
                }
            }
            other => return Err(format!("unknown option {other:?}")),
        }
        i += 1;
    }

    if opts.api_key_file.is_some() && opts.api_key_stdin {
        return Err("cannot pass both --api-key-file and --api-key-stdin".to_owned());
    }
    if opts.volume.is_some() && opts.data_dir_host.is_some() {
        return Err("cannot pass both --volume and --data-dir".to_owned());
    }
    if opts.native && opts.volume.is_some() {
        return Err("cannot use --volume with --native".to_owned());
    }

    Ok((opts, vendor_args))
}

/// Reads an API key or pairing code from a file or stdin into zeroized memory.
pub fn read_secret_source(
    file: Option<&PathBuf>,
    from_stdin: bool,
    label: &str,
) -> Result<Option<Zeroizing<String>>, String> {
    if let Some(path) = file {
        let raw = Zeroizing::new(
            fs::read_to_string(path)
                .map_err(|e| format!("cannot read {label} file {}: {e}", path.display()))?,
        );
        return parse_trimmed_secret(raw, label).map(Some);
    }
    if from_stdin {
        let mut raw = Zeroizing::new(String::new());
        io::stdin()
            .read_to_string(&mut raw)
            .map_err(|e| format!("cannot read {label} from stdin: {e}"))?;
        return parse_trimmed_secret(raw, label).map(Some);
    }
    Ok(None)
}

fn parse_trimmed_secret(
    mut raw: Zeroizing<String>,
    label: &str,
) -> Result<Zeroizing<String>, String> {
    while raw.ends_with('\n') || raw.ends_with('\r') {
        raw.pop();
    }
    let trimmed = Zeroizing::new(raw.trim().to_owned());
    if trimmed.is_empty() {
        return Err(format!("{label} is empty"));
    }
    Ok(trimmed)
}
