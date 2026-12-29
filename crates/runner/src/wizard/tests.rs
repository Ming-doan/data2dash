use std::{collections::VecDeque, fs, path::PathBuf, sync::Mutex};

use futures_util::future::BoxFuture;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    Failure,
    args::{Command, DataKind, WizardOptions, parse_command},
    azure::{normalize_azure_v1_url, normalize_custom_provider_url, render_codex_config},
    config_store::{AgentKind, AiConfig, AuthMethod, load_api_key, store_api_key},
    ops::{AiProgramOps, Slot},
    pair,
    pair::{PairOutcomeError, PairSuccess, PlatformClient},
    plan::{SetupPlan, collect_plan, write_plan},
    prompt::ScriptedPrompt,
    sign_in::{run_config, run_login, run_setup},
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

/// Records what happens to the logins, and answers as it is told.
struct FakeOps {
    installed: Mutex<bool>,
    vendor_logins: Mutex<VecDeque<bool>>,
    checks: Mutex<VecDeque<Result<(), String>>>,
    events: Mutex<Vec<String>>,
}

impl FakeOps {
    fn new(
        vendor_logins: impl IntoIterator<Item = bool>,
        checks: impl IntoIterator<Item = Result<(), &'static str>>,
    ) -> Self {
        let checks = checks.into_iter().map(|check| check.map_err(str::to_owned));
        Self {
            installed: Mutex::new(true),
            vendor_logins: Mutex::new(vendor_logins.into_iter().collect()),
            checks: Mutex::new(checks.collect()),
            events: Mutex::default(),
        }
    }

    fn note<T: Send + 'static>(
        &self,
        event: String,
        result: Result<T, String>,
    ) -> BoxFuture<'_, Result<T, String>> {
        self.events.lock().unwrap().push(event);
        Box::pin(async { result })
    }

    fn events(&self) -> Vec<String> {
        std::mem::take(&mut self.events.lock().unwrap())
    }
}

fn text(key: &SecretBytes) -> &str {
    std::str::from_utf8(key.as_bytes()).unwrap()
}

impl AiProgramOps for FakeOps {
    fn is_installed(&self, _agent: AgentKind) -> BoxFuture<'_, Result<bool, String>> {
        let installed = *self.installed.lock().unwrap();
        Box::pin(async move { Ok(installed) })
    }

    fn install(&self, agent: AgentKind) -> BoxFuture<'_, Result<(), String>> {
        *self.installed.lock().unwrap() = true;
        self.note(format!("install {agent}"), Ok(()))
    }

    fn begin(&self, login: AiConfig) -> BoxFuture<'_, Result<(), String>> {
        self.note(format!("begin {}", login.auth_method.as_str()), Ok(()))
    }

    fn vendor_login(
        &self,
        _method: AuthMethod,
        args: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, String>> {
        let ok = self.vendor_logins.lock().unwrap().pop_front();
        self.note(format!("login {}", args.join(" ")), Ok(ok.unwrap_or(true)))
    }

    fn codex_key_login(&self, key: SecretBytes) -> BoxFuture<'_, Result<(), String>> {
        self.note(format!("codex key {}", text(&key)), Ok(()))
    }

    fn check(
        &self,
        slot: Slot,
        login: AiConfig,
        key: Option<SecretBytes>,
    ) -> BoxFuture<'_, Result<(), String>> {
        let key = key.as_ref().map_or("no key", text);
        let address = login.provider_url.as_deref().unwrap_or("vendor");
        let result = self.checks.lock().unwrap().pop_front();
        let event = format!("check {slot:?} {key} {address}");
        self.note(event, result.unwrap_or(Ok(())))
    }

    fn keep(&self, method: AuthMethod) -> BoxFuture<'_, Result<(), String>> {
        self.note(format!("keep {}", method.as_str()), Ok(()))
    }

    fn discard(&self, method: AuthMethod) -> BoxFuture<'_, Result<(), String>> {
        self.note(format!("discard {}", method.as_str()), Ok(()))
    }
}

fn azure(url: &str) -> AiConfig {
    AiConfig {
        provider_url: Some(url.to_owned()),
        model: Some("my-deploy".to_owned()),
        ..AiConfig::without_provider(AuthMethod::AzureOpenAi)
    }
}

/// A data folder that is signed in with this method and key.
fn signed_in(dir: &TempDir, login: &AiConfig, key: &str) -> DataLayout {
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let key = Zeroizing::new(key.to_owned());
    store_api_key(&layout.secrets_dir(), login.auth_method, &key).unwrap();
    login.save(&layout).unwrap();
    layout
}

fn stored(layout: &DataLayout, method: AuthMethod) -> Option<String> {
    let key = load_api_key(&layout.secrets_dir(), method).unwrap()?;
    Some(text(&key).to_owned())
}

fn key_file(dir: &TempDir, key: &str) -> PathBuf {
    let path = dir.0.join("state/test.key");
    fs::write(&path, format!("{key}\n")).unwrap();
    path
}

fn server() -> ServerAddress {
    ServerAddress::parse("https://data.example.com").unwrap()
}

fn host() -> WizardOptions {
    WizardOptions {
        host_cpus: Some(4),
        host_mem_mb: Some(8192),
        ..Default::default()
    }
}

fn existing_runner() -> WizardOptions {
    WizardOptions {
        existing_name: Some("my-runner".to_owned()),
        existing_agent: Some(AgentKind::Codex),
        existing_auth: Some(AuthMethod::AzureOpenAi),
        ..host()
    }
}

fn plan(opts: &WizardOptions, io: &mut ScriptedPrompt) -> Result<SetupPlan, String> {
    collect_plan(opts, &server(), io)
}

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn paired() -> PairSuccess {
    PairSuccess {
        runner_id: Uuid::now_v7(),
        fingerprint: "XHF0-WNXX-FWTN-QMRG-4Q6N".to_owned(),
    }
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

    let config = render_codex_config(&azure("https://myres.openai.azure.com/openai/v1"))
        .unwrap()
        .unwrap();
    for line in [
        "model = \"my-deploy\"",
        "name = \"Azure\"",
        "wire_api = \"responses\"",
        "env_key = \"AZURE_OPENAI_API_KEY\"",
    ] {
        assert!(config.lines().any(|found| found == line), "{config}");
    }
}

#[test]
fn every_method_has_one_name_everywhere() {
    for method in AuthMethod::ALL {
        let name = method.as_str();
        assert_eq!(serde_json::to_value(method).unwrap(), name);
        assert_eq!(
            AuthMethod::parse_for_agent(method.agent(), name),
            Ok(method)
        );
    }
}

#[test]
fn a_setup_without_questions_takes_code_and_key_together() {
    let mut io = ScriptedPrompt::default();
    let args = svec(&[
        "--non-interactive",
        "--pairing-code-ready",
        "--api-key-ready",
        "--agent=codex",
        "--auth=azure",
        "--provider-url=https://demo.openai.azure.com",
        "--model=my-deploy",
        "--host-cpus=2",
        "--host-mem-mb=3900",
        "--plan=/plan",
    ]);
    let Command::Wizard(opts) = parse_command("wizard", &args).unwrap() else {
        panic!("expected the wizard");
    };
    let plan = plan(&opts, &mut io).unwrap();
    assert_eq!((plan.cpus, plan.memory_gb), (2, 4));
    assert_eq!(
        plan.sign_in,
        Some(azure("https://demo.openai.azure.com/openai/v1"))
    );

    let folder = std::env::temp_dir().join(format!("d2d-plan-{}", Uuid::now_v7()));
    write_plan(&folder, &plan).unwrap();
    let text = fs::read_to_string(&folder).unwrap();
    fs::remove_file(&folder).unwrap();
    assert!(text.contains("\nAUTH_METHOD=azure-openai\n"), "{text}");
    assert!(text.contains("\nDATA_KIND=volume\n"), "{text}");
}

#[test]
fn a_setup_without_questions_says_what_is_missing() {
    let mut io = ScriptedPrompt::default();
    let ready = WizardOptions {
        non_interactive: true,
        pairing_code_ready: true,
        api_key_ready: true,
        agent: Some(AgentKind::Claude),
        ..host()
    };
    let missing = |change: fn(&mut WizardOptions)| {
        let mut opts = ready.clone();
        change(&mut opts);
        plan(&opts, &mut ScriptedPrompt::default()).unwrap_err()
    };

    plan(&ready, &mut io).unwrap();
    assert!(missing(|opts| opts.pairing_code_ready = false).contains("--pairing-code"));
    assert!(missing(|opts| opts.api_key_ready = false).contains("--api-key-file"));
    assert!(missing(|opts| opts.auth_raw = Some("plan".into())).contains("needs a person"));
    assert!(missing(|opts| opts.memory_gb = Some(2)).contains("4 to 8 GB"));
    assert!(missing(|opts| opts.data_dir_host = Some("/a,b".into())).contains("commas"));
    assert!(io.outputs.is_empty());
}

#[test]
fn the_questions_lead_to_a_plan() {
    let mut io = ScriptedPrompt::new(
        [
            "bad-code",
            "7Q2M-0XKD-93TB",
            "2",
            "4",
            "https://demo.openai.azure.com/openai/deployments/x",
            "https://demo.openai.azure.com",
            "my-deploy",
            "9",
            "2",
            "",
            "2",
            "/srv/runner",
            "",
            "",
        ],
        [],
    );
    let plan = plan(&host(), &mut io).unwrap();

    assert_eq!(plan.pairing_code.as_deref(), Some("7Q2M-0XKD-93TB"));
    assert_eq!(plan.agent, AgentKind::Codex);
    assert_eq!(
        plan.sign_in,
        Some(azure("https://demo.openai.azure.com/openai/v1"))
    );
    assert_eq!((plan.cpus, plan.memory_gb), (2, 8));
    assert_eq!(plan.data_source, "/srv/runner");
    assert_eq!(plan.container_name, "data2dash-runner");
}

#[test]
fn a_second_run_keeps_pairing_and_sign_in_by_default() {
    let mut opts = existing_runner();
    let mut io = ScriptedPrompt::new([""; 9], []);
    let asked = plan(&opts, &mut io).unwrap();
    opts.non_interactive = true;
    let from_flags = plan(&opts, &mut io).unwrap();

    for plan in [asked, from_flags] {
        assert_eq!(plan.container_name, "my-runner");
        assert_eq!(plan.agent, AgentKind::Codex);
        assert_eq!(plan.sign_in, None);
        assert_eq!(plan.pairing_code, None);
    }
}

#[test]
fn native_wizard_skips_docker_questions_and_uses_native_data_dir() {
    let mut io = ScriptedPrompt::new(
        ["7Q2M-0XKD-93TB", "1", "3", "", "", ""],
        [],
    );
    let opts = WizardOptions {
        native: true,
        ..host()
    };
    let plan = plan(&opts, &mut io).unwrap();
    assert_eq!(plan.data_kind, DataKind::Bind);
    assert_eq!(plan.data_source, "/var/lib/data2dash");
    assert_eq!(plan.container_name, "data2dash-runner");
    assert_eq!(plan.cpus, 4);
    assert_eq!(plan.memory_gb, 8);
    let shown = io.outputs.join("\n");
    assert!(shown.contains("This machine has 4 CPU cores"), "{shown}");
    assert!(!shown.contains("Docker"), "{shown}");

    let non_interactive = WizardOptions {
        native: true,
        non_interactive: true,
        pairing_code_ready: true,
        api_key_ready: true,
        agent: Some(AgentKind::Claude),
        ..host()
    };
    let ni_plan = collect_plan(&non_interactive, &server(), &mut ScriptedPrompt::default()).unwrap();
    assert_eq!(ni_plan.data_kind, DataKind::Bind);
    assert_eq!(ni_plan.data_source, "/var/lib/data2dash");
}

#[tokio::test]
async fn a_wrong_code_can_be_corrected_and_a_paired_folder_needs_none() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let wrong = || Err(PairOutcomeError::PairingCodeInvalid);
    let platform = FakePlatform::new([wrong(), wrong(), Ok(paired())]);
    let quiet = WizardOptions {
        non_interactive: true,
        ..Default::default()
    };
    let code = || Some("7Q2M-0XKD-93TB".to_owned());

    let mut io = ScriptedPrompt::default();
    let refused = pair(&server(), &layout, code(), &quiet, &platform, &mut io).await;
    assert_eq!(refused, Err(Failure::Code));

    let mut io = ScriptedPrompt::new(["7Q2M-0XKD-93TB", "8R3N-1YKE-04VC"], []);
    let asking = WizardOptions::default();
    pair(&server(), &layout, None, &asking, &platform, &mut io)
        .await
        .unwrap();
    assert_eq!(
        *platform.seen_codes.lock().unwrap(),
        ["7Q2M-0XKD-93TB", "7Q2M-0XKD-93TB", "8R3N-1YKE-04VC"]
    );

    let mut io = ScriptedPrompt::default();
    pair(&server(), &layout, code(), &quiet, &platform, &mut io)
        .await
        .unwrap();
    assert!(io.outputs.iter().any(|line| line.contains("was not used")));
    assert_eq!(platform.seen_codes.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_rejected_key_leaves_the_old_sign_in() {
    let dir = TempDir::new();
    let method = AuthMethod::OpenAiApiKey;
    let layout = signed_in(&dir, &AiConfig::without_provider(method), "sk-old");
    let ops = FakeOps::new([], [Err("401 Unauthorized: sk-bad")]);
    let mut io = ScriptedPrompt::default();
    let opts = WizardOptions {
        non_interactive: true,
        agent: Some(AgentKind::Codex),
        api_key_file: Some(key_file(&dir, "sk-bad")),
        ..Default::default()
    };

    run_login(&layout, &opts, &[], &ops, &mut io)
        .await
        .unwrap_err();

    assert_eq!(stored(&layout, method).as_deref(), Some("sk-old"));
    assert_eq!(
        ops.events(),
        [
            "begin openai-api-key",
            "codex key sk-bad",
            "check Draft sk-bad vendor",
            "discard openai-api-key",
        ]
    );
    let shown = io.outputs.join("\n");
    assert!(shown.contains("401 Unauthorized: [key]"), "{shown}");
    assert!(shown.contains("was not changed"), "{shown}");
}

#[tokio::test]
async fn a_rejected_key_can_be_entered_again() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let ops = FakeOps::new([], [Err("401 Unauthorized")]);
    *ops.installed.lock().unwrap() = false;
    let mut io = ScriptedPrompt::new([""], ["", "sk-ant-bad", " sk-ant-good "]);
    let opts = WizardOptions {
        agent: Some(AgentKind::Claude),
        auth_raw: Some("anthropic-api-key".to_owned()),
        ..Default::default()
    };

    run_setup(&layout, &opts, &ops, &mut io).await.unwrap();

    let method = AuthMethod::AnthropicApiKey;
    assert_eq!(stored(&layout, method).as_deref(), Some("sk-ant-good"));
    let config = fs::read_to_string(layout.state_dir().join("ai-config.json")).unwrap();
    for shown in [config, io.outputs.join("\n")] {
        assert!(!shown.contains("sk-ant"), "{shown}");
    }
    assert_eq!(ops.events()[0], "install claude");
}

#[tokio::test]
async fn an_expired_device_code_can_be_tried_again() {
    let dir = TempDir::new();
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let ops = FakeOps::new([false, true], []);
    let mut io = ScriptedPrompt::new(["y"], []);
    let opts = WizardOptions {
        agent: Some(AgentKind::Codex),
        auth_raw: Some("chatgpt-device".to_owned()),
        ..Default::default()
    };

    run_setup(&layout, &opts, &ops, &mut io).await.unwrap();

    let events = ops.events();
    let logins = events
        .iter()
        .filter(|event| *event == "login --device-auth");
    assert_eq!(logins.count(), 2);
    assert_eq!(events.last().unwrap(), "keep chatgpt-device");
    let shown = io.outputs.join("\n");
    assert!(shown.contains("beta") && shown.contains("security settings"));
}

#[tokio::test]
async fn vendor_options_change_the_method() {
    let dir = TempDir::new();
    let key = AiConfig::without_provider(AuthMethod::AnthropicApiKey);
    let layout = signed_in(&dir, &key, "sk-ant-old");
    let ops = FakeOps::new([], [Err("not signed in")]);
    let opts = WizardOptions::default();
    let args = svec(&["--sso"]);

    let mut io = ScriptedPrompt::new(["n"], []);
    run_login(&layout, &opts, &args, &ops, &mut io)
        .await
        .unwrap_err();
    assert_eq!(AiConfig::load(&layout).unwrap(), Some(key));

    ops.events();
    run_login(&layout, &opts, &args, &ops, &mut io)
        .await
        .unwrap();
    let saved = AiConfig::load(&layout).unwrap().unwrap();
    assert_eq!(saved.auth_method, AuthMethod::ClaudePlan);
    assert_eq!(
        ops.events(),
        [
            "begin claude-plan",
            "login --sso",
            "check Draft no key vendor",
            "keep claude-plan",
        ]
    );
}

#[test]
fn the_method_follows_the_vendor_options() {
    use AuthMethod::{AnthropicApiKey, AnthropicConsole, ChatGptDevice, ClaudePlan, OpenAiApiKey};
    let claude = AgentKind::Claude;
    let codex = AgentKind::Codex;
    for (agent, option, before, after) in [
        (claude, "--console", Some(ClaudePlan), AnthropicConsole),
        (claude, "--claudeai", Some(AnthropicConsole), ClaudePlan),
        (claude, "--sso", Some(AnthropicApiKey), ClaudePlan),
        (claude, "--email", Some(AnthropicConsole), AnthropicConsole),
        (claude, "--email", Some(AnthropicApiKey), ClaudePlan),
        (claude, "--email", None, ClaudePlan),
        (
            codex,
            "--with-access-token",
            Some(OpenAiApiKey),
            ChatGptDevice,
        ),
    ] {
        let method = AuthMethod::from_vendor_args(agent, &svec(&[option]), before);
        assert_eq!(method, after, "{option} after {before:?}");
    }
}

#[tokio::test]
async fn config_never_mixes_a_program_with_a_method_of_the_other() {
    let dir = TempDir::new();
    let codex = AiConfig::without_provider(AuthMethod::OpenAiApiKey);
    let layout = signed_in(&dir, &codex, "sk-old");
    let ops = FakeOps::new([], []);
    let mut opts = WizardOptions {
        non_interactive: true,
        agent: Some(AgentKind::Claude),
        ..Default::default()
    };
    let mut io = ScriptedPrompt::default();

    run_config(&layout, &opts, &ops, &mut io).await.unwrap_err();
    assert_eq!(AiConfig::load(&layout).unwrap(), Some(codex));
    assert!(ops.events().is_empty());

    opts.api_key_file = Some(key_file(&dir, "sk-ant-new"));
    run_config(&layout, &opts, &ops, &mut io).await.unwrap();
    let saved = AiConfig::load(&layout).unwrap().unwrap();
    assert_eq!(saved.auth_method, AuthMethod::AnthropicApiKey);
    assert!(
        ops.events()
            .contains(&"check Draft sk-ant-new vendor".to_owned())
    );
}

#[tokio::test]
async fn a_stored_key_never_goes_to_a_new_address() {
    let dir = TempDir::new();
    let old = "https://old.openai.azure.com/openai/v1";
    let new = "https://new.openai.azure.com/openai/v1";
    let layout = signed_in(&dir, &azure(old), "azure-old");
    let ops = FakeOps::new([], []);
    let mut io = ScriptedPrompt::default();
    let change = |url: Option<&str>, model: Option<&str>| WizardOptions {
        non_interactive: true,
        provider_url: url.map(str::to_owned),
        model: model.map(str::to_owned),
        ..Default::default()
    };

    run_config(&layout, &change(Some(new), None), &ops, &mut io)
        .await
        .unwrap_err();
    assert!(ops.events().is_empty());
    assert_eq!(AiConfig::load(&layout).unwrap(), Some(azure(old)));

    run_config(&layout, &change(None, Some("other")), &ops, &mut io)
        .await
        .unwrap();
    assert!(
        ops.events()
            .contains(&format!("check Draft azure-old {old}"))
    );
    let saved = AiConfig::load(&layout).unwrap().unwrap();
    assert_eq!(saved.model.as_deref(), Some("other"));
}

#[tokio::test]
async fn setup_can_keep_the_current_sign_in() {
    let dir = TempDir::new();
    let login = AiConfig::without_provider(AuthMethod::AnthropicApiKey);
    let layout = signed_in(&dir, &login, "sk-ant-old");
    let ops = FakeOps::new([], [Ok(()), Err("401 Unauthorized")]);
    let mut io = ScriptedPrompt::default();
    let opts = WizardOptions {
        non_interactive: true,
        agent: Some(AgentKind::Claude),
        auth_raw: Some("current".to_owned()),
        ..Default::default()
    };

    run_setup(&layout, &opts, &ops, &mut io).await.unwrap();
    assert_eq!(ops.events(), ["check Current sk-ant-old vendor"]);

    run_setup(&layout, &opts, &ops, &mut io).await.unwrap_err();
    let method = AuthMethod::AnthropicApiKey;
    assert_eq!(stored(&layout, method).as_deref(), Some("sk-ant-old"));
}
