//! The questions about sign-in, size and place, and the same checks for flags.

use super::{
    args::{DataKind, WizardOptions},
    azure::{normalize_azure_v1_url, normalize_custom_provider_url, validate_model_name},
    config_store::{AgentKind, AiConfig, AuthMethod},
    prompt::{PromptIo, prompt_choice},
};

pub const DEFAULT_CONTAINER_NAME: &str = "data2dash-runner";
pub const DEFAULT_VOLUME_NAME: &str = "data2dash-data";
pub const DEFAULT_NATIVE_DATA_DIR: &str = "/var/lib/data2dash";
const MIN_MEMORY_GB: u32 = 4;

/// The limits of the machine, and what fits it.
pub struct Machine {
    pub cpus: u32,
    pub memory_mb: u64,
}

impl Machine {
    pub fn of(opts: &WizardOptions) -> Result<Self, String> {
        Ok(Self {
            cpus: opts.host_cpus.ok_or("--host-cpus is required")?.max(1),
            memory_mb: opts.host_mem_mb.ok_or("--host-mem-mb is required")?,
        })
    }

    pub fn default_cpus(&self) -> u32 {
        self.cpus.min(4)
    }

    /// A machine that is sold with 4 GB reports a little less.
    pub fn max_memory(&self) -> u32 {
        u32::try_from(self.memory_mb / 1024)
            .unwrap_or(u32::MAX)
            .max(MIN_MEMORY_GB)
    }

    pub fn default_memory(&self) -> u32 {
        self.max_memory().min(8)
    }

    pub fn check_cpus(&self, cpus: u32) -> Result<u32, String> {
        if (1..=self.cpus).contains(&cpus) {
            return Ok(cpus);
        }
        Err(format!("Choose 1 to {} CPU cores.", self.cpus))
    }

    pub fn check_memory(&self, memory: u32) -> Result<u32, String> {
        let max = self.max_memory();
        if (MIN_MEMORY_GB..=max).contains(&memory) {
            return Ok(memory);
        }
        Err(format!("Choose {MIN_MEMORY_GB} to {max} GB of memory."))
    }
}

/// Asks how to sign in. A method, address or model that a flag gives is not asked for.
pub fn ask_method(
    agent: AgentKind,
    current: Option<AuthMethod>,
    opts: &WizardOptions,
    io: &mut dyn PromptIo,
) -> Result<AiConfig, String> {
    if let Some(method) = opts.method(agent)? {
        return ask_provider(method, opts, io);
    }
    let methods: Vec<AuthMethod> = AuthMethod::ALL
        .into_iter()
        .filter(|method| method.agent() == agent)
        .collect();
    let labels: Vec<String> = methods.iter().map(|method| describe(*method)).collect();
    let default = current
        .and_then(|current| methods.iter().position(|method| *method == current))
        .or_else(|| {
            methods
                .iter()
                .position(|method| *method == agent.key_method())
        })
        .unwrap_or(0);
    let chosen = prompt_choice(
        io,
        &format!("How do you want to sign in to {}?", agent.label()),
        &labels.iter().map(String::as_str).collect::<Vec<_>>(),
        default,
    )?;
    ask_provider(methods[chosen], opts, io)
}

fn describe(method: AuthMethod) -> String {
    let hint = match method {
        AuthMethod::AnthropicConsole => ", billed as API use",
        AuthMethod::OpenAiApiKey => " (recommended)",
        AuthMethod::ChatGptDevice => " (beta)",
        _ => "",
    };
    format!("{}{hint}", method.label())
}

/// Asks for the address and the model name of a method that has them.
pub fn ask_provider(
    method: AuthMethod,
    opts: &WizardOptions,
    io: &mut dyn PromptIo,
) -> Result<AiConfig, String> {
    let mut login = AiConfig::without_provider(method);
    if !method.has_provider() {
        return Ok(login);
    }
    let (address, model) = match method {
        AuthMethod::AzureOpenAi => (
            "Address of the Azure resource, such as https://my-resource.openai.azure.com: ",
            "Name of the deployment. It is best when it equals the model name: ",
        ),
        _ => (
            "Address of the provider, such as https://api.example.com/v1: ",
            "Model name: ",
        ),
    };
    let url = match &opts.provider_url {
        Some(url) => check_address(method, url)?,
        None => ask(io, address, |text| check_address(method, text))?,
    };
    io.print(&format!("Using {url}"));
    io.print("This address will receive your questions and samples of your results.");
    login.provider_url = Some(url);
    login.model = Some(match &opts.model {
        Some(name) => check_model(method, name)?,
        None => ask(io, model, |text| check_model(method, text))?,
    });
    Ok(login)
}

/// The same for a setup without questions.
pub fn provider_from_flags(method: AuthMethod, opts: &WizardOptions) -> Result<AiConfig, String> {
    let mut login = AiConfig::without_provider(method);
    if method.has_provider() {
        let url = opts
            .provider_url
            .as_deref()
            .ok_or_else(|| format!("--provider-url is required for {}", method.as_str()))?;
        let model = opts
            .model
            .as_deref()
            .ok_or_else(|| format!("--model is required for {}", method.as_str()))?;
        login.provider_url = Some(check_address(method, url)?);
        login.model = Some(check_model(method, model)?);
    }
    Ok(login)
}

fn check_address(method: AuthMethod, text: &str) -> Result<String, String> {
    match method {
        AuthMethod::AzureOpenAi => normalize_azure_v1_url(text),
        _ => normalize_custom_provider_url(text),
    }
}

fn check_model(method: AuthMethod, text: &str) -> Result<String, String> {
    let label = match method {
        AuthMethod::AzureOpenAi => "Azure deployment name",
        _ => "Model name",
    };
    validate_model_name(text, label)
}

/// Asks until the answer is accepted.
pub fn ask<T>(
    io: &mut dyn PromptIo,
    prompt: &str,
    check: impl Fn(&str) -> Result<T, String>,
) -> Result<T, String> {
    loop {
        match check(&io.prompt_line(prompt)?) {
            Ok(value) => return Ok(value),
            Err(error) => io.print(&error),
        }
    }
}

/// Like [`ask`], but an empty answer means `default`.
fn ask_or<T>(
    io: &mut dyn PromptIo,
    question: &str,
    default: &str,
    check: impl Fn(&str) -> Result<T, String>,
) -> Result<T, String> {
    ask(io, &format!("{question} [{default}]: "), |text| {
        let text = text.trim();
        check(if text.is_empty() { default } else { text })
    })
}

pub fn ask_cpus(machine: &Machine, default: u32, io: &mut dyn PromptIo) -> Result<u32, String> {
    ask_or(io, "CPU cores", &default.to_string(), |text| {
        machine.check_cpus(whole_number(text)?)
    })
}

pub fn ask_memory(machine: &Machine, default: u32, io: &mut dyn PromptIo) -> Result<u32, String> {
    ask_or(io, "Memory in GB", &default.to_string(), |text| {
        machine.check_memory(whole_number(text.trim_end_matches(['g', 'G', 'b', 'B']))?)
    })
}

fn whole_number(text: &str) -> Result<u32, String> {
    text.trim()
        .parse()
        .map_err(|_| "Enter a whole number.".to_owned())
}

pub fn ask_place(
    current: Option<(DataKind, &str)>,
    io: &mut dyn PromptIo,
) -> Result<(DataKind, String), String> {
    let default = usize::from(matches!(current, Some((DataKind::Bind, _))));
    let choice = prompt_choice(
        io,
        "Where should the runner keep its data?",
        &[
            "In a Docker volume (recommended)",
            "In a folder of this machine",
        ],
        default,
    )?;
    let kind = [DataKind::Volume, DataKind::Bind][choice];
    let known = current
        .filter(|(of, _)| *of == kind)
        .map(|(_, source)| source);
    let source = match (kind, known) {
        (DataKind::Volume, known) => ask_or(
            io,
            "Name of the volume",
            known.unwrap_or(DEFAULT_VOLUME_NAME),
            check_name,
        )?,
        (DataKind::Bind, Some(known)) => ask_or(io, "Folder", known, check_folder)?,
        (DataKind::Bind, None) => ask(io, "A new or empty folder: ", check_folder)?,
    };
    Ok((kind, source))
}

pub fn ask_name(default: &str, io: &mut dyn PromptIo) -> Result<String, String> {
    ask_or(
        io,
        "Name of the runner on this machine",
        default,
        check_name,
    )
}

/// The names that Docker accepts for containers and volumes.
pub fn check_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
    if name.len() >= 2 && name.bytes().all(allowed) && name.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(name.to_owned());
    }
    Err(format!(
        "{name:?} is not a valid name. Use letters, digits, '.', '_' and '-'."
    ))
}

/// Docker separates the parts of a mount with commas, so a path cannot contain one.
pub fn check_folder(path: &str) -> Result<String, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("Enter a folder.".to_owned());
    }
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, ',' | '"'))
    {
        return Err("The path must not contain commas, quotes or line breaks.".to_owned());
    }
    Ok(path.to_owned())
}
