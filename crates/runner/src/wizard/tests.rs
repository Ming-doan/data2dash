use std::{
    collections::VecDeque,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use futures_util::future::BoxFuture;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    args::{Command, WizardOptions, parse_command, read_secret_source},
    azure::{normalize_azure_v1_url, normalize_custom_provider_url, render_codex_provider_toml},
    collect_plan,
    config_store::{AgentKind, AiConfig, AuthMethod, load_api_key},
    execute_setup,
    install_ai::AiProgramOps,
    pair::{PairOutcomeError, PairSuccess, PlatformClient},
    prompt::ScriptedPrompt,
    run_config, run_login,
};
use crate::{connect::ServerAddress, layout::DataLayout, secrets::SecretBytes};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("d2d-wizard-test-{}", Uuid::now_v7())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FakePlatform {
    pair_outcomes: Mutex<VecDeque<Result<PairSuccess, PairOutcomeError>>>,
    seen_codes: Mutex<Vec<String>>,
}

impl FakePlatform {
    fn new(outcomes: impl IntoIterator<Item = Result<PairSuccess, PairOutcomeError>>) -> Self {
        Self {
            pair_outcomes: Mutex::new(outcomes.into_iter().collect()),
            seen_codes: Mutex::new(Vec::new()),
        }
    }
}

impl PlatformClient for FakePlatform {
    fn pair_once(
        &self,
        _server: ServerAddress,
        layout: DataLayout,
        code: String,
    ) -> BoxFuture<'_, Result<PairSuccess, PairOutcomeError>> {
        self.seen_codes.lock().unwrap().push(code);
        let next = self
            .pair_outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(PairSuccess {
                    runner_id: Uuid::now_v7(),
                    fingerprint: "ABCD-EFGH-IJKL-MNOP-QRST".to_owned(),
                })
            });
        Box::pin(async move {
            if let Ok(ref ok) = next {
                // Persist runner.json like real pairing does so `is_already_paired` flips.
                let files = crate::identity::IdentityFiles::open(layout.root()).unwrap();
                let id = files.identity().unwrap();
                files.save_runner_id(&id, ok.runner_id).unwrap();
            }
            next
        })
    }

    fn revoke_self(
        &self,
        _server: ServerAddress,
        _layout: DataLayout,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

struct FakeAiOps {
    installed: Mutex<bool>,
    login_outcomes: Mutex<VecDeque<bool>>,
    verify_outcomes: Mutex<VecDeque<Result<(), String>>>,
    recorded_logins: Mutex<Vec<(AgentKind, Vec<String>)>>,
    recorded_toml: Mutex<Vec<String>>,
    recorded_codex_key_len: Mutex<Option<usize>>,
    recorded_verify_keys: Mutex<Vec<Option<String>>>,
}

impl FakeAiOps {
    fn new(
        installed: bool,
        login_outcomes: impl IntoIterator<Item = bool>,
        verify_outcomes: impl IntoIterator<Item = Result<(), String>>,
    ) -> Self {
        Self {
            installed: Mutex::new(installed),
            login_outcomes: Mutex::new(login_outcomes.into_iter().collect()),
            verify_outcomes: Mutex::new(verify_outcomes.into_iter().collect()),
            recorded_logins: Mutex::new(Vec::new()),
            recorded_toml: Mutex::new(Vec::new()),
            recorded_codex_key_len: Mutex::new(None),
            recorded_verify_keys: Mutex::new(Vec::new()),
        }
    }
}

impl AiProgramOps for FakeAiOps {
    fn is_installed(&self, _agent: AgentKind) -> BoxFuture<'_, Result<bool, String>> {
        let val = *self.installed.lock().unwrap();
        Box::pin(async move { Ok(val) })
    }

    fn install(&self, _agent: AgentKind) -> BoxFuture<'_, Result<(), String>> {
        *self.installed.lock().unwrap() = true;
        Box::pin(async { Ok(()) })
    }

    fn run_interactive_login(
        &self,
        agent: AgentKind,
        args: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, String>> {
        self.recorded_logins.lock().unwrap().push((agent, args));
        let ok = self
            .login_outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(true);
        Box::pin(async move { Ok(ok) })
    }

    fn run_codex_with_api_key(&self, key: SecretBytes) -> BoxFuture<'_, Result<(), String>> {
        *self.recorded_codex_key_len.lock().unwrap() = Some(key.len());
        Box::pin(async { Ok(()) })
    }

    fn write_codex_config(&self, toml: String) -> BoxFuture<'_, Result<(), String>> {
        self.recorded_toml.lock().unwrap().push(toml);
        Box::pin(async { Ok(()) })
    }

    fn verify(
        &self,
        _config: AiConfig,
        key: Option<SecretBytes>,
    ) -> BoxFuture<'_, Result<(), String>> {
        let key_str = key.map(|k| String::from_utf8(k.as_bytes().to_vec()).unwrap());
        self.recorded_verify_keys.lock().unwrap().push(key_str);
        let res = self
            .verify_outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(()));
        Box::pin(async move { res })
    }
}

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn cli_rejects_raw_api_key_flags_and_parses_vendor_passthrough() {
    for bad in [
        svec(&["--api-key", "sk-secret"]),
        svec(&["--api-key=sk-secret"]),
        svec(&["--api-key-file", "/tmp/k", "--api-key-stdin"]),
    ] {
        assert!(parse_command("wizard", &bad).is_err(), "{bad:?}");
    }

    let cmd = parse_command(
        "login",
        &svec(&[
            "--agent",
            "claude",
            "--",
            "--sso",
            "--email",
            "ada@example.com",
        ]),
    )
    .unwrap();
    match cmd {
        Command::Login {
            options,
            vendor_args,
        } => {
            assert_eq!(options.agent, Some(AgentKind::Claude));
            assert_eq!(vendor_args, svec(&["--sso", "--email", "ada@example.com"]));
        }
        _ => panic!("expected Login command"),
    }
}

#[test]
fn azure_v1_url_rules_normalize_and_reject_legacy_forms() {
    assert_eq!(
        normalize_azure_v1_url("https://myres.openai.azure.com").unwrap(),
        "https://myres.openai.azure.com/openai/v1"
    );
    assert_eq!(
        normalize_azure_v1_url("https://myres.services.ai.azure.com/").unwrap(),
        "https://myres.services.ai.azure.com/openai/v1"
    );
    assert_eq!(
        normalize_azure_v1_url("https://myres.openai.azure.com/openai/v1/").unwrap(),
        "https://myres.openai.azure.com/openai/v1"
    );

    for bad in [
        "http://myres.openai.azure.com",
        "https://myres.openai.azure.com/openai/v1?api-version=2024-10-21",
        "https://myres.openai.azure.com/openai/deployments/gpt-5/chat/completions",
        "https://api.example.com/v1",
        "",
    ] {
        let err = normalize_azure_v1_url(bad).unwrap_err();
        assert!(
            err.contains("/openai/v1"),
            "missing v1 guidance for {bad:?}: {err}"
        );
    }

    assert_eq!(
        normalize_custom_provider_url("http://127.0.0.1:8080/v1/").unwrap(),
        "http://127.0.0.1:8080/v1"
    );
    assert!(normalize_custom_provider_url("http://remote.example.com/v1").is_err());

    let toml = render_codex_provider_toml(
        "azure",
        "Azure",
        "https://myres.openai.azure.com/openai/v1",
        "my-deploy",
        "AZURE_OPENAI_API_KEY",
    );
    assert!(toml.contains("name = \"Azure\""), "{toml}");
    assert!(toml.contains("wire_api = \"responses\""), "{toml}");
    assert!(
        toml.contains("env_key = \"AZURE_OPENAI_API_KEY\""),
        "{toml}"
    );
    assert!(toml.contains("model = \"my-deploy\""), "{toml}");
}

#[test]
fn non_interactive_mode_refuses_plan_logins_and_reads_key_from_file() {
    let server = ServerAddress::parse("https://data.example.com").unwrap();
    let dir = TempDir::new();
    let key_file = dir.0.join("api.key");
    fs::create_dir_all(&dir.0).unwrap();
    fs::write(&key_file, "sk-test-from-file\n").unwrap();

    // Plan login must fail in --non-interactive.
    let mut io = ScriptedPrompt::default();
    let plan_opts = WizardOptions {
        non_interactive: true,
        pairing_code: Some("7Q2M-0XKD-93TB".to_owned()),
        agent: Some(AgentKind::Claude),
        auth_raw: Some("claude-plan".to_owned()),
        host_cpus: Some(4),
        host_mem_mb: Some(8192),
        ..Default::default()
    };
    let err = collect_plan(&plan_opts, &server, false, &mut io).unwrap_err();
    assert!(err.contains("interactive terminal"), "{err}");

    // Non-interactive Azure OpenAI with key file succeeds.
    let azure_opts = WizardOptions {
        non_interactive: true,
        pairing_code: Some("7Q2M-0XKD-93TB".to_owned()),
        agent: Some(AgentKind::Codex),
        auth_raw: Some("azure-openai".to_owned()),
        provider_url: Some("https://demo.openai.azure.com".to_owned()),
        model: Some("gpt-5-codex".to_owned()),
        api_key_file: Some(key_file.clone()),
        host_cpus: Some(4),
        host_mem_mb: Some(8192),
        ..Default::default()
    };
    let plan = collect_plan(&azure_opts, &server, false, &mut io).unwrap();
    assert_eq!(
        plan.provider_url.as_deref(),
        Some("https://demo.openai.azure.com/openai/v1")
    );
    assert_eq!(plan.model.as_deref(), Some("gpt-5-codex"));
    let secret = read_secret_source(azure_opts.api_key_file.as_ref(), false, "API key")
        .unwrap()
        .unwrap();
    assert_eq!(secret.as_str(), "sk-test-from-file");
}

#[tokio::test]
async fn wizard_retries_bad_pairing_code_and_rejected_api_key_without_restarting() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let server = ServerAddress::parse("https://data.example.com").unwrap();

    // First pairing attempt returns PairingCodeInvalid, second succeeds.
    let platform = FakePlatform::new([
        Err(PairOutcomeError::PairingCodeInvalid),
        Ok(PairSuccess {
            runner_id: Uuid::now_v7(),
            fingerprint: "XHF0-WNXX-FWTN-QMRG-4Q6N".to_owned(),
        }),
    ]);

    // First API key verify fails (rejected key), second succeeds.
    let ai_ops = FakeAiOps::new(false, [], [Err("invalid API key (401)".to_owned()), Ok(())]);

    let mut io = ScriptedPrompt::new(
        [
            // Step 1: invalid syntax, then syntactically valid (will be rejected by server).
            "bad-code",
            "7Q2M-0XKD-93TB",
            // Step 2: Claude Code (1)
            "1",
            // Step 3: Anthropic API key (3)
            "3",
            // Step 4: CPUs, memory, data location (1 = volume), volume name, container name
            "2",
            "4",
            "1",
            "d2d-vol",
            "my-runner",
            // Step 5: Proceed [Y/n]
            "y",
            // Step 6 pairing retry after server rejects first code:
            "8R3N-1YKE-04VC",
            // Step 6 retry sign-in after key rejected [Y/n]:
            "y",
        ],
        [
            // First API key (rejected)
            "sk-ant-bad-key",
            // Second API key (accepted)
            "sk-ant-good-key",
        ],
    );

    let opts = WizardOptions {
        host_cpus: Some(4),
        host_mem_mb: Some(8192),
        ..Default::default()
    };
    let mut plan = collect_plan(&opts, &server, false, &mut io).unwrap();
    execute_setup(
        &server, &layout, &mut plan, None, &opts, &platform, &ai_ops, &mut io,
    )
    .await
    .unwrap();

    // Verify both pairing codes were tried without restarting wizard.
    assert_eq!(
        *platform.seen_codes.lock().unwrap(),
        vec!["7Q2M-0XKD-93TB", "8R3N-1YKE-04VC"]
    );
    // Verify good key is in SecretStore and bad key was overwritten/replaced.
    let stored = load_api_key(&layout.secrets_dir(), AuthMethod::AnthropicApiKey)
        .unwrap()
        .unwrap();
    assert_eq!(stored.as_bytes(), b"sk-ant-good-key");
    // Verify ai-config.json does NOT contain the API key.
    let cfg_json = fs::read_to_string(layout.state_dir().join("ai-config.json")).unwrap();
    assert!(!cfg_json.contains("sk-ant-good-key"));
    assert!(!cfg_json.contains("sk-ant-bad-key"));
    // Verify verify was called twice (bad then good).
    assert_eq!(
        *ai_ops.recorded_verify_keys.lock().unwrap(),
        vec![
            Some("sk-ant-bad-key".to_owned()),
            Some("sk-ant-good-key".to_owned())
        ]
    );
}

#[tokio::test]
async fn rejected_non_interactive_key_is_removed_from_secret_store() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let server = ServerAddress::parse("https://data.example.com").unwrap();
    let platform = FakePlatform::new([Ok(PairSuccess {
        runner_id: Uuid::now_v7(),
        fingerprint: "XHF0-WNXX-FWTN-QMRG-4Q6N".to_owned(),
    })]);
    let ai_ops = FakeAiOps::new(true, [], [Err("401 unauthorized".to_owned())]);
    let mut io = ScriptedPrompt::default();

    let opts = WizardOptions {
        non_interactive: true,
        pairing_code: Some("7Q2M-0XKD-93TB".to_owned()),
        agent: Some(AgentKind::Codex),
        auth_raw: Some("api-key".to_owned()),
        api_key_stdin: true,
        host_cpus: Some(4),
        host_mem_mb: Some(8192),
        ..Default::default()
    };
    let mut plan = collect_plan(&opts, &server, false, &mut io).unwrap();
    let err = execute_setup(
        &server,
        &layout,
        &mut plan,
        Some(Zeroizing::new("sk-openai-bad".to_owned())),
        &opts,
        &platform,
        &ai_ops,
        &mut io,
    )
    .await
    .unwrap_err();
    assert!(err.contains("401 unauthorized"));
    assert!(
        load_api_key(&layout.secrets_dir(), AuthMethod::OpenAiApiKey)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn chatgpt_device_login_shows_beta_warning_and_retries_expired_code() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let server = ServerAddress::parse("https://data.example.com").unwrap();
    let platform = FakePlatform::new([Ok(PairSuccess {
        runner_id: Uuid::now_v7(),
        fingerprint: "XHF0-WNXX-FWTN-QMRG-4Q6N".to_owned(),
    })]);
    // First device login fails (expired), second succeeds.
    let ai_ops = FakeAiOps::new(true, [false, true], [Ok(())]);

    let mut io = ScriptedPrompt::new(
        [
            "7Q2M-0XKD-93TB",
            "2", // Codex
            "2", // ChatGPT plan with device code
            "2",
            "4",
            "1",
            "",
            "",
            "y",
            // Retry after expired device code:
            "y",
        ],
        [],
    );
    let opts = WizardOptions {
        host_cpus: Some(4),
        host_mem_mb: Some(8192),
        ..Default::default()
    };
    let mut plan = collect_plan(&opts, &server, false, &mut io).unwrap();
    execute_setup(
        &server, &layout, &mut plan, None, &opts, &platform, &ai_ops, &mut io,
    )
    .await
    .unwrap();

    assert!(
        io.outputs
            .iter()
            .any(|line| line.contains("beta") && line.contains("ChatGPT security settings"))
    );
    assert_eq!(
        *ai_ops.recorded_logins.lock().unwrap(),
        vec![
            (AgentKind::Codex, vec!["--device-auth".to_owned()]),
            (AgentKind::Codex, vec!["--device-auth".to_owned()]),
        ]
    );
}

#[tokio::test]
async fn login_and_config_update_existing_runner() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let ai_ops = Arc::new(FakeAiOps::new(true, [true], [Ok(()), Ok(())]));
    let mut io = ScriptedPrompt::default();

    // `data2dash login -- --sso` without saved config and without --agent fails cleanly.
    let err = run_login(
        &layout,
        &WizardOptions::default(),
        &svec(&["--sso"]),
        ai_ops.as_ref(),
        &mut io,
    )
    .await
    .unwrap_err();
    assert!(err.contains("--agent"), "{err}");
    // Wait: without saved config and without --agent, it fails cleanly; with --agent it runs!
    let opts = WizardOptions {
        agent: Some(AgentKind::Claude),
        ..Default::default()
    };
    run_login(&layout, &opts, &svec(&["--sso"]), ai_ops.as_ref(), &mut io)
        .await
        .unwrap();
    assert_eq!(
        *ai_ops.recorded_logins.lock().unwrap(),
        vec![(AgentKind::Claude, vec!["--sso".to_owned()])]
    );

    // `data2dash config` switching to Azure OpenAI v1.
    let cfg_opts = WizardOptions {
        agent: Some(AgentKind::Codex),
        auth_raw: Some("azure-openai".to_owned()),
        provider_url: Some("https://contoso.openai.azure.com".to_owned()),
        model: Some("gpt-5-codex".to_owned()),
        ..Default::default()
    };
    run_config(&layout, &cfg_opts, false, ai_ops.as_ref(), &mut io)
        .await
        .unwrap();

    let saved = AiConfig::load(&layout).unwrap().unwrap();
    assert_eq!(saved.agent, AgentKind::Codex);
    assert_eq!(saved.auth_method, AuthMethod::AzureOpenAi);
    assert_eq!(
        saved.provider_url.as_deref(),
        Some("https://contoso.openai.azure.com/openai/v1")
    );
    let toml = ai_ops.recorded_toml.lock().unwrap();
    assert_eq!(toml.len(), 1);
    assert!(toml[0].contains("name = \"Azure\""));
    assert!(toml[0].contains("base_url = \"https://contoso.openai.azure.com/openai/v1\""));
}
