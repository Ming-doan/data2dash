//! Installation, sign-in execution, and verification for Claude Code and Codex inside `agent/`.

use std::{path::PathBuf, time::Duration};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::config_store::{AgentKind, AiConfig, AuthMethod};
use crate::{
    launcher::{
        Launcher,
        spec::{LaunchSpec, ResourceLimits, Role},
    },
    layout::DataLayout,
    secrets::SecretBytes,
};

const CLAUDE_BASE_URL: &str = "https://downloads.claude.ai/claude-code-releases";
const CODEX_RELEASES_BASE_URL: &str = "https://releases.openai.com/codex";
const CODEX_GITHUB_API_LATEST: &str = "https://api.github.com/repos/openai/codex/releases/latest";

/// Operations against the AI vendor CLI inside the isolated `agent` user.
pub trait AiProgramOps: Send + Sync {
    fn is_installed(&self, agent: AgentKind) -> BoxFuture<'_, Result<bool, String>>;
    fn install(&self, agent: AgentKind) -> BoxFuture<'_, Result<(), String>>;
    fn run_interactive_login(
        &self,
        agent: AgentKind,
        args: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, String>>;
    fn run_codex_with_api_key(&self, key: SecretBytes) -> BoxFuture<'_, Result<(), String>>;
    fn write_codex_config(&self, toml: String) -> BoxFuture<'_, Result<(), String>>;
    fn verify(
        &self,
        config: AiConfig,
        key: Option<SecretBytes>,
    ) -> BoxFuture<'_, Result<(), String>>;
}

/// Real [`AiProgramOps`] backed by [`Launcher`] and official vendor releases.
pub struct LauncherAiOps {
    layout: DataLayout,
    launcher: Launcher,
    http: reqwest::Client,
}

impl LauncherAiOps {
    pub fn new(layout: DataLayout, launcher: Launcher) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("data2dash-runner/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| format!("cannot initialize HTTP client: {e}"))?;
        Ok(Self {
            layout,
            launcher,
            http,
        })
    }

    fn agent_bin(&self, agent: AgentKind) -> PathBuf {
        self.layout.agent_bin_dir().join(agent.as_str())
    }

    fn agent_env(
        &self,
        config: Option<&AiConfig>,
        key: Option<&SecretBytes>,
    ) -> Result<Vec<(String, Zeroizing<String>)>, String> {
        let mut env = Vec::new();
        let home = self.layout.agent_home_dir();
        env.push((
            "CLAUDE_CONFIG_DIR".to_owned(),
            Zeroizing::new(home.join(".claude").display().to_string()),
        ));
        env.push((
            "CODEX_HOME".to_owned(),
            Zeroizing::new(home.join(".codex").display().to_string()),
        ));
        for var in [
            "HTTPS_PROXY",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
            "SSL_CERT_FILE",
            "TERM",
        ] {
            if let Ok(val) = std::env::var(var)
                && !val.trim().is_empty()
            {
                env.push((var.to_owned(), Zeroizing::new(val)));
            }
        }
        if let (Some(cfg), Some(secret)) = (config, key)
            && let Some(env_name) = cfg.auth_method.env_var_name()
        {
            let text = std::str::from_utf8(secret.as_bytes())
                .map_err(|_| "API key is not valid UTF-8".to_owned())?;
            env.push((env_name.to_owned(), Zeroizing::new(text.to_owned())));
        }
        Ok(env)
    }

    fn agent_limits(wall_time: Duration) -> ResourceLimits {
        ResourceLimits {
            wall_time,
            cpu_seconds: wall_time.as_secs().max(30),
            memory_bytes: None,
            ..ResourceLimits::agent_default()
        }
    }

    async fn run_agent_checked(
        &self,
        program: PathBuf,
        args: Vec<String>,
        env: Vec<(String, Zeroizing<String>)>,
        stdin: Option<&[u8]>,
        wall_time: Duration,
    ) -> Result<(), String> {
        let spec = LaunchSpec {
            role: Role::Agent,
            program,
            args,
            cwd: self.layout.agent_empty_dir(),
            env,
            limits: Self::agent_limits(wall_time),
        };
        let out = match stdin {
            Some(bytes) => {
                self.launcher
                    .run_with_stdin(spec, bytes, CancellationToken::new())
                    .await
            }
            None => {
                self.launcher
                    .run_output(spec, CancellationToken::new())
                    .await
            }
        }
        .map_err(|e| format!("failed to run AI command: {e}"))?;

        if out.timed_out {
            return Err("command timed out".to_owned());
        }
        if out.status.is_some_and(|s| s.success()) {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!(
                "exited with {}",
                out.status
                    .map_or_else(|| "unknown status".to_owned(), |s| s.to_string())
            )
        };
        Err(detail)
    }

    async fn install_claude(&self) -> Result<(), String> {
        let platform = match std::env::consts::ARCH {
            "x86_64" => "linux-x64",
            "aarch64" => "linux-arm64",
            other => {
                return Err(format!(
                    "unsupported CPU architecture for Claude Code: {other}"
                ));
            }
        };

        let version = self
            .http
            .get(format!("{CLAUDE_BASE_URL}/latest"))
            .send()
            .await
            .map_err(|e| format!("cannot reach Claude Code downloads: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Claude Code version check failed: {e}"))?
            .text()
            .await
            .map_err(|e| format!("cannot read Claude Code version: {e}"))?;
        let version = version.trim();
        if !is_valid_semver_prefix(version) {
            return Err("unexpected response from Claude Code release server".to_owned());
        }

        let manifest_bytes = self
            .http
            .get(format!("{CLAUDE_BASE_URL}/{version}/manifest.json"))
            .send()
            .await
            .map_err(|e| format!("cannot fetch Claude Code manifest: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Claude Code manifest request failed: {e}"))?
            .bytes()
            .await
            .map_err(|e| format!("cannot read Claude Code manifest: {e}"))?;
        let manifest: ClaudeManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("invalid Claude Code manifest: {e}"))?;

        let expected = manifest
            .platforms
            .get(platform)
            .map(|p| p.checksum.as_str())
            .filter(|c| is_sha256_hex(c))
            .ok_or_else(|| format!("platform {platform} missing from Claude Code manifest"))?;

        let bytes = self
            .http
            .get(format!("{CLAUDE_BASE_URL}/{version}/{platform}/claude"))
            .send()
            .await
            .map_err(|e| format!("cannot download Claude Code binary: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Claude Code binary download failed: {e}"))?
            .bytes()
            .await
            .map_err(|e| format!("cannot read Claude Code binary: {e}"))?;

        verify_sha256(&bytes, expected, "Claude Code")?;

        let dest = self.agent_bin(AgentKind::Claude);
        let script = format!(
            "set -eu; tmp=\"{}.tmp.$$\"; cat > \"$tmp\"; chmod 0700 \"$tmp\"; mv \"$tmp\" \"{}\"",
            dest.display(),
            dest.display()
        );
        self.run_agent_checked(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), script],
            self.agent_env(None, None)?,
            Some(&bytes),
            Duration::from_secs(120),
        )
        .await
    }

    async fn install_codex(&self) -> Result<(), String> {
        let target = match std::env::consts::ARCH {
            "x86_64" => "codex-x86_64-unknown-linux-musl",
            "aarch64" => "codex-aarch64-unknown-linux-musl",
            other => return Err(format!("unsupported CPU architecture for Codex: {other}")),
        };
        let asset_name = format!("{target}.tar.gz");

        let (version, expected_digest, primary_url, fallback_url) =
            self.resolve_codex_release(&asset_name).await?;

        let archive = match self
            .download_verified_codex(&primary_url, expected_digest.as_deref())
            .await
        {
            Ok(bytes) => bytes,
            Err(primary_err) => {
                if let Some(fb) = fallback_url {
                    self.download_verified_codex(&fb, expected_digest.as_deref())
                        .await
                        .map_err(|fb_err| {
                            format!("Codex download failed ({primary_err}; fallback {fb_err})")
                        })?
                } else {
                    return Err(format!("Codex {version} download failed: {primary_err}"));
                }
            }
        };

        let dest = self.agent_bin(AgentKind::Codex);
        let tmp_base = self.layout.agent_tmp_dir();
        let script = format!(
            "set -eu; tmp=$(mktemp -d \"{}/codex.XXXXXX\"); \
             trap 'rm -rf \"$tmp\"' EXIT; \
             tar -xzf - -C \"$tmp\"; \
             mv \"$tmp/{target}\" \"{}.tmp.$$\"; \
             chmod 0700 \"{}.tmp.$$\"; \
             mv \"{}.tmp.$$\" \"{}\"",
            tmp_base.display(),
            dest.display(),
            dest.display(),
            dest.display(),
            dest.display(),
        );
        self.run_agent_checked(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), script],
            self.agent_env(None, None)?,
            Some(&archive),
            Duration::from_secs(120),
        )
        .await
    }

    async fn resolve_codex_release(
        &self,
        asset_name: &str,
    ) -> Result<(String, Option<String>, String, Option<String>), String> {
        let primary_meta = self
            .http
            .get(format!("{CODEX_RELEASES_BASE_URL}/channels/latest"))
            .send()
            .await;

        let release: CodexRelease = match primary_meta {
            Ok(resp) if resp.status().is_success() => {
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("cannot read Codex release metadata: {e}"))?;
                serde_json::from_slice(&bytes)
                    .map_err(|e| format!("invalid Codex release metadata: {e}"))?
            }
            _ => {
                let bytes = self
                    .http
                    .get(CODEX_GITHUB_API_LATEST)
                    .send()
                    .await
                    .map_err(|e| format!("cannot reach Codex releases: {e}"))?
                    .error_for_status()
                    .map_err(|e| format!("Codex release lookup failed: {e}"))?
                    .bytes()
                    .await
                    .map_err(|e| format!("cannot read GitHub Codex metadata: {e}"))?;
                serde_json::from_slice(&bytes)
                    .map_err(|e| format!("invalid GitHub Codex metadata: {e}"))?
            }
        };

        let version = release
            .tag_name
            .strip_prefix("rust-v")
            .unwrap_or(&release.tag_name)
            .to_owned();
        if !is_valid_semver_prefix(&version) {
            return Err("unexpected Codex version tag".to_owned());
        }
        let digest = release
            .assets
            .iter()
            .find(|a| a.name == asset_name)
            .and_then(|a| a.digest.as_deref())
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|h| is_sha256_hex(h))
            .map(str::to_owned);

        let primary_url = format!("{CODEX_RELEASES_BASE_URL}/releases/{version}/{asset_name}");
        let fallback_url = Some(format!(
            "https://github.com/openai/codex/releases/download/rust-v{version}/{asset_name}"
        ));
        Ok((version, digest, primary_url, fallback_url))
    }

    async fn download_verified_codex(
        &self,
        url: &str,
        expected_sha256: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        let bytes = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(expected) = expected_sha256 {
            verify_sha256(&bytes, expected, "Codex")?;
        }
        Ok(bytes.to_vec())
    }
}

impl AiProgramOps for LauncherAiOps {
    fn is_installed(&self, agent: AgentKind) -> BoxFuture<'_, Result<bool, String>> {
        let bin = self.agent_bin(agent);
        Box::pin(async move {
            let script = format!("test -x \"{}\"", bin.display());
            Ok(self
                .run_agent_checked(
                    PathBuf::from("/bin/sh"),
                    vec!["-c".to_owned(), script],
                    self.agent_env(None, None)?,
                    None,
                    Duration::from_secs(10),
                )
                .await
                .is_ok())
        })
    }

    fn install(&self, agent: AgentKind) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            match agent {
                AgentKind::Claude => self.install_claude().await,
                AgentKind::Codex => self.install_codex().await,
            }
        })
    }

    fn run_interactive_login(
        &self,
        agent: AgentKind,
        args: Vec<String>,
    ) -> BoxFuture<'_, Result<bool, String>> {
        Box::pin(async move {
            let program = self.agent_bin(agent);
            let full_args = match agent {
                AgentKind::Claude => {
                    let mut v = vec!["auth".to_owned(), "login".to_owned()];
                    v.extend(args);
                    v
                }
                AgentKind::Codex => {
                    let mut v = vec!["login".to_owned()];
                    v.extend(args);
                    v
                }
            };
            let spec = LaunchSpec {
                role: Role::Agent,
                program,
                args: full_args,
                cwd: self.layout.agent_empty_dir(),
                env: self.agent_env(None, None)?,
                limits: Self::agent_limits(Duration::from_secs(900)),
            };
            let status = self
                .launcher
                .run_interactive(spec)
                .await
                .map_err(|e| format!("cannot run interactive login: {e}"))?;
            Ok(status.success())
        })
    }

    fn run_codex_with_api_key(&self, key: SecretBytes) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let mut input = Zeroizing::new(key.as_bytes().to_vec());
            input.push(b'\n');
            self.run_agent_checked(
                self.agent_bin(AgentKind::Codex),
                vec!["login".to_owned(), "--with-api-key".to_owned()],
                self.agent_env(None, None)?,
                Some(&input),
                Duration::from_secs(30),
            )
            .await
        })
    }

    fn write_codex_config(&self, toml: String) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let script = "set -eu; mkdir -p \"$CODEX_HOME\"; chmod 0700 \"$CODEX_HOME\"; \
                          cat > \"$CODEX_HOME/config.toml\"; chmod 0600 \"$CODEX_HOME/config.toml\"";
            self.run_agent_checked(
                PathBuf::from("/bin/sh"),
                vec!["-c".to_owned(), script.to_owned()],
                self.agent_env(None, None)?,
                Some(toml.as_bytes()),
                Duration::from_secs(15),
            )
            .await
        })
    }

    fn verify(
        &self,
        config: AiConfig,
        key: Option<SecretBytes>,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let env = self.agent_env(Some(&config), key.as_ref())?;
            let bin = self.agent_bin(config.agent);
            match config.agent {
                AgentKind::Claude => {
                    self.run_agent_checked(
                        bin.clone(),
                        vec!["auth".to_owned(), "status".to_owned()],
                        env.clone(),
                        None,
                        Duration::from_secs(30),
                    )
                    .await
                    .map_err(|e| format!("Claude Code status check failed: {e}"))?;

                    self.run_agent_checked(
                        bin,
                        vec!["-p".to_owned(), "Reply with OK".to_owned()],
                        env,
                        None,
                        Duration::from_secs(60),
                    )
                    .await
                    .map_err(|e| format!("Claude Code test message failed: {e}"))?;
                }
                AgentKind::Codex => {
                    match config.auth_method {
                        AuthMethod::OpenAiApiKey | AuthMethod::ChatGptDevice => {
                            self.run_agent_checked(
                                bin.clone(),
                                vec!["login".to_owned(), "status".to_owned()],
                                env.clone(),
                                None,
                                Duration::from_secs(30),
                            )
                            .await
                            .map_err(|e| format!("Codex status check failed: {e}"))?;
                        }
                        AuthMethod::CustomProvider | AuthMethod::AzureOpenAi => {
                            self.run_agent_checked(
                                bin.clone(),
                                vec!["--version".to_owned()],
                                env.clone(),
                                None,
                                Duration::from_secs(15),
                            )
                            .await
                            .map_err(|e| format!("Codex binary check failed: {e}"))?;
                        }
                        _ => {}
                    }

                    self.run_agent_checked(
                        bin,
                        vec![
                            "exec".to_owned(),
                            "--skip-git-repo-check".to_owned(),
                            "--sandbox".to_owned(),
                            "read-only".to_owned(),
                            "Reply with OK".to_owned(),
                        ],
                        env,
                        None,
                        Duration::from_secs(90),
                    )
                    .await
                    .map_err(|e| format!("Codex test message failed: {e}"))?;
                }
            }
            Ok(())
        })
    }
}

#[derive(Deserialize)]
struct ClaudeManifest {
    platforms: std::collections::HashMap<String, ClaudePlatform>,
}

#[derive(Deserialize)]
struct ClaudePlatform {
    checksum: String,
}

#[derive(Deserialize)]
struct CodexRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<CodexAsset>,
}

#[derive(Deserialize)]
struct CodexAsset {
    name: String,
    #[serde(default)]
    digest: Option<String>,
}

fn is_valid_semver_prefix(value: &str) -> bool {
    let core = value.split('-').next().unwrap_or("");
    let mut parts = core.split('.');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(a), Some(b), Some(c), None)
            if !a.is_empty()
                && !b.is_empty()
                && !c.is_empty()
                && a.bytes().all(|x| x.is_ascii_digit())
                && b.bytes().all(|x| x.is_ascii_digit())
                && c.bytes().all(|x| x.is_ascii_digit())
    )
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn verify_sha256(bytes: &[u8], expected_hex: &str, name: &str) -> Result<(), String> {
    let digest = Sha256::digest(bytes);
    let mut actual = String::with_capacity(64);
    for b in digest {
        let _ = std::fmt::Write::write_fmt(&mut actual, format_args!("{b:02x}"));
    }
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(format!("{name} download checksum mismatch"));
    }
    Ok(())
}
