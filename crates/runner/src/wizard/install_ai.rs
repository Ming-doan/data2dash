//! Installs the vendors' own releases of Claude Code and Codex into `agent/bin`.

use std::{collections::HashMap, fmt::Write, path::PathBuf, time::Duration};

use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::{config_store::AgentKind, ops::success};
use crate::{
    launcher::{
        Launcher,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    layout::DataLayout,
};

const CLAUDE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";
const CODEX_RELEASES: &str = "https://releases.openai.com/codex";
const CODEX_GITHUB_API: &str = "https://api.github.com/repos/openai/codex/releases/latest";
const CODEX_GITHUB_FILES: &str = "https://github.com/openai/codex/releases/download";

/// The largest file that an install may write. In December 2026 Codex has 317 MB and Claude Code
/// 326 MB, above the limit for a program at work.
const MAX_PROGRAM_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// The longest pause in a download. There is no limit for all of it, because lines can be slow.
const READ_LIMIT: Duration = Duration::from_secs(60);
const WRITE_LIMIT: Duration = Duration::from_secs(300);
const VERSION_LIMIT: Duration = Duration::from_secs(30);

pub struct Installer<'a> {
    layout: &'a DataLayout,
    launcher: &'a Launcher,
    http: reqwest::Client,
}

impl<'a> Installer<'a> {
    pub fn new(layout: &'a DataLayout, launcher: &'a Launcher) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("data2dash-runner/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT_LIMIT)
            .read_timeout(READ_LIMIT)
            .build()
            .map_err(|error| format!("cannot prepare the download: {error}"))?;
        Ok(Self {
            layout,
            launcher,
            http,
        })
    }

    /// Without a version it takes the newest one.
    pub async fn install_claude(&self, version: Option<&str>) -> Result<(), String> {
        let platform = match std::env::consts::ARCH {
            "x86_64" => "linux-x64",
            "aarch64" => "linux-arm64",
            other => return Err(format!("Claude Code does not support {other}")),
        };
        let version = match version {
            Some(version) => version.to_owned(),
            None => self.latest_claude().await?,
        };
        if !is_version(&version) {
            return Err("the download server gave no version of Claude Code".to_owned());
        }
        let release = format!("{CLAUDE_RELEASES}/{version}");
        let manifest: ClaudeManifest = self.get_json(&format!("{release}/manifest.json")).await?;
        let checksum = manifest
            .platforms
            .get(platform)
            .map(|file| file.checksum.as_str())
            .ok_or_else(|| format!("Claude Code {version} has no program for {platform}"))?;
        let program = self
            .get_checked(&format!("{release}/{platform}/claude"), checksum)
            .await?;
        self.write_program(AgentKind::Claude, r#"cat > "$new""#, &program)
            .await
    }

    /// Installs the newest Claude Code, unless it is there already. Returns a new version.
    pub async fn update_claude(&self) -> Result<Option<String>, String> {
        let latest = self.latest_claude().await?;
        let changed = self.bring_claude_to(&latest).await?;
        Ok(changed.then_some(latest))
    }

    async fn latest_claude(&self) -> Result<String, String> {
        let answer = self.get(&format!("{CLAUDE_RELEASES}/latest")).await?;
        Ok(String::from_utf8_lossy(&answer).trim().to_owned())
    }

    /// Whether it had to install.
    async fn bring_claude_to(&self, version: &str) -> Result<bool, String> {
        if self.installed_claude().await.as_deref() == Some(version) {
            return Ok(false);
        }
        self.install_claude(Some(version)).await?;
        Ok(true)
    }

    async fn installed_claude(&self) -> Option<String> {
        let spec = LaunchSpec {
            role: Role::Agent,
            program: self.layout.agent_bin_dir().join(AgentKind::Claude.as_str()),
            args: vec!["--version".to_owned()],
            cwd: self.layout.agent_empty_dir(),
            env: Vec::new(),
            limits: ResourceLimits {
                wall_time: VERSION_LIMIT,
                // The program reserves far more address space than it uses.
                memory_bytes: None,
                ..ResourceLimits::agent_default()
            },
        };
        let stop = CancellationToken::new();
        let output = self.launcher.run_output(spec, stop).await.ok()?;
        output.status.filter(|status| status.success())?;
        let printed = String::from_utf8(output.stdout).ok()?;
        printed.split_whitespace().next().map(str::to_owned)
    }

    pub async fn install_codex(&self) -> Result<(), String> {
        let file = match std::env::consts::ARCH {
            "x86_64" => "codex-x86_64-unknown-linux-musl",
            "aarch64" => "codex-aarch64-unknown-linux-musl",
            other => return Err(format!("Codex does not support {other}")),
        };
        let archive = format!("{file}.tar.gz");
        let vendor = format!("{CODEX_RELEASES}/channels/latest");
        let release = match self.codex_release(&vendor, &archive).await {
            Ok(release) => release,
            Err(vendor) => self
                .codex_release(CODEX_GITHUB_API, &archive)
                .await
                .map_err(|github| format!("{vendor}. GitHub: {github}"))?,
        };
        let CodexRelease { version, checksum } = release;
        let urls = [
            format!("{CODEX_RELEASES}/releases/{version}/{archive}"),
            format!("{CODEX_GITHUB_FILES}/rust-v{version}/{archive}"),
        ];
        let program = match self.get_checked(&urls[0], &checksum).await {
            Ok(program) => program,
            Err(vendor) => self
                .get_checked(&urls[1], &checksum)
                .await
                .map_err(|github| format!("{vendor}. GitHub: {github}"))?,
        };
        let unpack = format!(r#"tar -xzOf - {file} > "$new""#);
        self.write_program(AgentKind::Codex, &unpack, &program)
            .await
    }

    async fn codex_release(&self, url: &str, archive: &str) -> Result<CodexRelease, String> {
        let answer: CodexAnswer = self.get_json(url).await?;
        let version = answer
            .tag_name
            .strip_prefix("rust-v")
            .unwrap_or(&answer.tag_name);
        if !is_version(version) {
            return Err(format!("{url} gave no version of Codex"));
        }
        let checksum = answer
            .assets
            .iter()
            .find(|asset| asset.name == archive)
            .and_then(|asset| asset.digest.as_deref()?.strip_prefix("sha256:"))
            .ok_or_else(|| format!("{url} gave no checksum for {archive}"))?;
        Ok(CodexRelease {
            version: version.to_owned(),
            checksum: checksum.to_owned(),
        })
    }

    async fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let failed = |error: reqwest::Error| format!("cannot load {url}: {}", error.without_url());
        let answer = self.http.get(url).send().await.map_err(failed)?;
        let answer = answer.error_for_status().map_err(failed)?;
        Ok(answer.bytes().await.map_err(failed)?.into())
    }

    async fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T, String> {
        serde_json::from_slice(&self.get(url).await?)
            .map_err(|error| format!("cannot read the answer of {url}: {error}"))
    }

    async fn get_checked(&self, url: &str, checksum: &str) -> Result<Vec<u8>, String> {
        let bytes = self.get(url).await?;
        if !hex_sha256(&bytes).eq_ignore_ascii_case(checksum) {
            return Err(format!("{url} does not have the published checksum"));
        }
        Ok(bytes)
    }

    /// Runs `write`, a shell command that turns its input into the file `$new`. The program gets
    /// its name only when it is complete, so an old one stays until then.
    async fn write_program(
        &self,
        agent: AgentKind,
        write: &str,
        input: &[u8],
    ) -> Result<(), String> {
        let program = self.layout.agent_bin_dir().join(agent.as_str());
        let script = format!(
            r#"new=$1.new; trap 'rm -f "$new"' EXIT; {write}; chmod 0700 "$new"; mv "$new" "$1""#
        );
        let spec = LaunchSpec {
            role: Role::Agent,
            program: PathBuf::from("/bin/sh"),
            args: ["-euc", &script, "sh", &program.display().to_string()]
                .map(str::to_owned)
                .to_vec(),
            cwd: self.layout.agent_empty_dir(),
            env: Vec::new(),
            limits: ResourceLimits {
                wall_time: WRITE_LIMIT,
                max_file_bytes: Some(MAX_PROGRAM_BYTES),
                ..ResourceLimits::own_script()
            },
        };
        let output = self
            .launcher
            .run_with_stdin(spec, input, CancellationToken::new())
            .await
            .map_err(|error| format!("cannot write {}: {error}", agent.label()))?;
        success(output).map_err(|error| format!("cannot write {}: {error}", agent.label()))
    }
}

#[derive(Deserialize)]
struct ClaudeManifest {
    platforms: HashMap<String, ClaudeFile>,
}

#[derive(Deserialize)]
struct ClaudeFile {
    checksum: String,
}

/// The answers of OpenAI and of GitHub have the same form.
#[derive(Deserialize)]
struct CodexAnswer {
    tag_name: String,
    assets: Vec<CodexAsset>,
}

#[derive(Deserialize)]
struct CodexAsset {
    name: String,
    digest: Option<String>,
}

struct CodexRelease {
    version: String,
    checksum: String,
}

/// Three numbers, and maybe a suffix after a hyphen.
fn is_version(value: &str) -> bool {
    let (numbers, suffix) = value.split_once('-').unwrap_or((value, ""));
    let numbers: Vec<&str> = numbers.split('.').collect();
    numbers.len() == 3
        && numbers
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use uuid::Uuid;

    use super::*;
    use crate::launcher::UserSwitch;

    #[tokio::test]
    async fn a_program_of_the_real_size_can_be_written() {
        let folder = std::env::temp_dir().join(format!("d2d-install-test-{}", Uuid::now_v7()));
        let layout = DataLayout::init(&folder, None).unwrap();
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        let installer = Installer::new(&layout, &launcher).unwrap();

        // The size of Claude Code 2.1.358. The file has a hole, so it takes no space.
        let written = installer
            .write_program(
                AgentKind::Claude,
                r#"cat > "$new"; truncate -s 326460080 "$new""#,
                b"program",
            )
            .await;
        let program = layout.agent_bin_dir().join("claude");
        let file = fs::metadata(&program);
        fs::remove_dir_all(&folder).unwrap();

        written.unwrap();
        let file = file.unwrap();
        assert_eq!(file.len(), 326_460_080);
        assert_eq!(file.permissions().mode() & 0o777, 0o700);
    }

    #[tokio::test]
    async fn the_installed_version_is_not_loaded_again() {
        let folder = std::env::temp_dir().join(format!("d2d-version-test-{}", Uuid::now_v7()));
        let layout = DataLayout::init(&folder, None).unwrap();
        let launcher = Launcher::new(layout.clone(), UserSwitch::CurrentUser);
        let installer = Installer::new(&layout, &launcher).unwrap();
        installer
            .write_program(
                AgentKind::Claude,
                r#"cat > "$new""#,
                b"#!/bin/sh\necho '2.1.355 (Claude Code)'\n",
            )
            .await
            .unwrap();

        let installed = installer.bring_claude_to("2.1.355").await;
        fs::remove_dir_all(&folder).unwrap();

        assert_eq!(installed, Ok(false));
    }

    #[test]
    fn versions_with_path_characters_are_refused() {
        for good in ["2.1.358", "0.180.0", "0.181.0-alpha.1"] {
            assert!(is_version(good), "{good}");
        }
        for bad in ["", "2.1", "2.1.x", "../2.1.3", "2.1.3-a/../b", "<html>"] {
            assert!(!is_version(bad), "{bad}");
        }
    }
}
