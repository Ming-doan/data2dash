use std::{
    collections::HashSet,
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
};

use uuid::Uuid;

use super::{claude::home::login_env, *};
use crate::{
    launcher::UserSwitch,
    wizard::{
        config_store::AiConfig,
        ops::{AiProgramOps, LauncherAiOps, Slot},
    },
};

struct TestRunner {
    folder: PathBuf,
    layout: DataLayout,
    launcher: Launcher,
}

impl TestRunner {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("d2d-agents-test-{}", Uuid::now_v7()));
        let layout = DataLayout::init(&folder, None).unwrap();
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        Self {
            folder,
            layout,
            launcher,
        }
    }

    fn ops(&self) -> LauncherAiOps {
        LauncherAiOps::new(self.layout.clone(), self.launcher.clone())
    }

    /// Like the real one, it needs an existing `CODEX_HOME`, and the key that the settings name.
    fn install_fake_codex(&self) {
        let program = self.layout.agent_bin_dir().join("codex");
        let script = r#"#!/bin/sh
[ -d "$CODEX_HOME" ] || { echo "CODEX_HOME points to a path that does not exist" >&2; exit 1; }
case "$1 $2" in
"login --with-api-key") read -r key; echo "$key" >"$CODEX_HOME/auth.json" ;;
"login status") [ -f "$CODEX_HOME/auth.json" ] || { echo "Not logged in" >&2; exit 1; } ;;
"exec "*)
    if [ -f "$CODEX_HOME/config.toml" ] && [ -z "${AZURE_OPENAI_API_KEY:-}" ]; then
        echo "Missing environment variable: AZURE_OPENAI_API_KEY" >&2
        exit 1
    fi
    read -r rest && { echo "the input is not closed" >&2; exit 1; }
    exit 0
    ;;
esac
"#;
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o700)).unwrap();
    }
}

impl Drop for TestRunner {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn value<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    env.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn secret(text: &str) -> SecretBytes {
    SecretBytes::new(text.as_bytes().to_vec())
}

#[test]
fn each_method_has_its_own_home() {
    let layout = DataLayout::from_root(Path::new("/data"));
    let homes: HashSet<PathBuf> = AuthMethod::ALL
        .into_iter()
        .flat_map(|method| [login_home(&layout, method), draft_home(&layout, method)])
        .collect();
    assert_eq!(homes.len(), 14);

    for method in AuthMethod::ALL {
        let home = login_home(&layout, method);
        let env = env_in(&home, method, None).unwrap();
        let folders: &[&str] = match method.agent() {
            AgentKind::Claude => &["HOME", "CLAUDE_CONFIG_DIR", "ANTHROPIC_CONFIG_DIR"],
            AgentKind::Codex => &["HOME", "CODEX_HOME"],
        };
        for name in folders {
            let folder = Path::new(value(&env, name).unwrap());
            assert!(folder.starts_with(&home), "{name} of {method:?}");
        }
    }
}

#[test]
fn the_key_is_only_in_the_environment_of_the_key_method() {
    let layout = DataLayout::from_root(Path::new("/data"));
    let key = secret("sk-ant-fake");
    let env = |method| login_env(&layout, method, Some(&key)).unwrap();

    let with_key = env(AuthMethod::AnthropicApiKey);
    assert_eq!(value(&with_key, "ANTHROPIC_API_KEY"), Some("sk-ant-fake"));
    for method in [AuthMethod::ClaudePlan, AuthMethod::AnthropicConsole] {
        let without = env(method);
        assert!(without.iter().all(|(_, value)| !value.contains("sk-ant")));
    }
}

#[tokio::test]
async fn a_kept_draft_replaces_the_login_and_nothing_else() {
    let runner = TestRunner::new();
    let method = AuthMethod::AnthropicConsole;
    let home = login_home(&runner.layout, method);
    claude::home::prepare_home(&runner.launcher, &runner.layout, method)
        .await
        .unwrap();
    fs::create_dir_all(home.join(".config/anthropic")).unwrap();
    fs::write(home.join(".config/anthropic/old"), "old").unwrap();
    fs::write(home.join(".claude/.credentials.json"), "old").unwrap();
    fs::create_dir(home.join(".claude/projects")).unwrap();
    fs::write(home.join(".claude/projects/session"), "session").unwrap();

    new_draft(&runner.launcher, &runner.layout, method)
        .await
        .unwrap();
    let draft = draft_home(&runner.layout, method);
    fs::create_dir_all(draft.join(".config/anthropic")).unwrap();
    fs::write(draft.join(".config/anthropic/new"), "new").unwrap();
    assert!(home.join(".config/anthropic/old").exists());
    keep_draft(&runner.launcher, &runner.layout, method)
        .await
        .unwrap();

    assert!(home.join(".config/anthropic/new").is_file());
    assert!(!home.join(".config/anthropic/old").exists());
    assert!(!home.join(".claude/.credentials.json").exists());
    assert!(home.join(".claude/projects/session").is_file());
    assert!(!draft.exists());
}

#[tokio::test]
async fn codex_finds_its_folder_and_no_settings_of_another_method() {
    let runner = TestRunner::new();
    runner.install_fake_codex();
    let ops = runner.ops();
    let azure = AiConfig {
        agent: AgentKind::Codex,
        auth_method: AuthMethod::AzureOpenAi,
        provider_url: Some("https://demo.openai.azure.com/openai/v1".to_owned()),
        model: Some("demo".to_owned()),
    };
    ops.begin(azure.clone()).await.unwrap();
    ops.check(Slot::Draft, azure.clone(), Some(secret("azure-fake")))
        .await
        .unwrap();
    ops.keep(AuthMethod::AzureOpenAi).await.unwrap();

    let openai = AiConfig::without_provider(AuthMethod::OpenAiApiKey);
    ops.begin(openai.clone()).await.unwrap();
    ops.codex_key_login(secret("sk-fake\n")).await.unwrap();
    ops.check(Slot::Draft, openai.clone(), Some(secret("sk-fake")))
        .await
        .unwrap();
    ops.keep(AuthMethod::OpenAiApiKey).await.unwrap();

    ops.check(Slot::Current, openai, Some(secret("sk-fake")))
        .await
        .unwrap();
    ops.check(Slot::Current, azure, Some(secret("azure-fake")))
        .await
        .unwrap();
}
