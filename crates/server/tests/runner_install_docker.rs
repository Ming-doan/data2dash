//! End-to-end Docker integration test for `install.sh`, `data2dash` CLI, reconnect, and `--prune`.

mod runner_support;
mod support;

use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use axum::Router;
use data2dash_protocol::{
    handshake::AuthChannel,
    identity::{Base64, Challenge, Context, Paired, PairingCode, Proof, PublicKeys},
    message::{Hello, refusal},
};
use data2dash_server::{
    app,
    features::runners::{AuthError, Authenticated, RunnerAuth, RunnerIdentity, Runners, Sighting},
    http::client_ip::ClientIp,
    state::AppState,
};
use futures_util::future::BoxFuture;
use runner_support::{net::Authority, no_database, serve};
use tokio::net::TcpListener;
use uuid::Uuid;

static RUNNER_IMAGE: OnceLock<String> = OnceLock::new();

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

fn runner_image() -> &'static str {
    RUNNER_IMAGE.get_or_init(|| {
        if let Ok(image) = std::env::var("D2D_TEST_RUNNER_IMAGE")
            && !image.trim().is_empty()
        {
            return image;
        }
        let tag = "data2dash-runner:installer-test";
        let root = workspace_root();
        let dockerfile = root.join("deploy/docker/runner/Dockerfile");
        let status = Command::new("docker")
            .args(["build", "-f"])
            .arg(&dockerfile)
            .args(["-t", tag])
            .arg(&root)
            .status()
            .expect("docker build must execute");
        assert!(status.success(), "docker build failed");
        tag.to_owned()
    })
}

struct DockerCleanup {
    container: String,
    volume: String,
    temp_dir: PathBuf,
}

impl Drop for DockerCleanup {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.container])
            .output();
        let _ = Command::new("docker")
            .args(["volume", "rm", "-f", &self.volume])
            .output();
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

#[derive(Default)]
struct MemoryAuthState {
    expected_code: String,
    runner_id: Uuid,
    account_id: Uuid,
    keys: Option<PublicKeys>,
    revoked: bool,
    login_count: usize,
}

/// In-memory `RunnerAuth` so `just test-integration` runs without a PostgreSQL server.
#[derive(Clone)]
struct MemoryRunnerAuth {
    platform: String,
    inner: Arc<Mutex<MemoryAuthState>>,
}

impl MemoryRunnerAuth {
    fn new(platform: String, expected_code: &str, runner_id: Uuid, account_id: Uuid) -> Self {
        Self {
            platform,
            inner: Arc::new(Mutex::new(MemoryAuthState {
                expected_code: expected_code.to_owned(),
                runner_id,
                account_id,
                ..Default::default()
            })),
        }
    }

    fn is_revoked(&self) -> bool {
        self.inner.lock().unwrap().revoked
    }

    fn login_count(&self) -> usize {
        self.inner.lock().unwrap().login_count
    }
}

impl RunnerAuth for MemoryRunnerAuth {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        _address: ClientIp,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<Authenticated, AuthError>> {
        Box::pin(async move {
            let mut nonce = Base64([0; 32]);
            getrandom::fill(&mut nonce.0).unwrap();
            channel
                .send(&Challenge {
                    platform: self.platform.clone(),
                    nonce,
                })
                .await?;
            let context = Context {
                platform: &self.platform,
                versions: hello.versions,
                nonce: &nonce,
            };
            match channel.receive().await? {
                Proof::Pair(pairing) => {
                    pairing
                        .verify(context)
                        .map_err(|_| AuthError::Refused(refusal::UNAUTHORIZED))?;
                    let (runner_id, account_id) = {
                        let mut st = self.inner.lock().unwrap();
                        if st.revoked || pairing.code.to_string() != st.expected_code {
                            return Err(AuthError::Refused(refusal::PAIRING_CODE_INVALID));
                        }
                        st.keys = Some(pairing.keys);
                        (st.runner_id, st.account_id)
                    };
                    channel.send(&Paired { runner_id }).await?;
                    Ok(Authenticated {
                        identity: RunnerIdentity {
                            runner_id,
                            account_id,
                        },
                        instance_id: pairing.instance_id,
                    })
                }
                Proof::Login(login) => {
                    let (runner_id, account_id, signing_key, revoked) = {
                        let mut st = self.inner.lock().unwrap();
                        let keys = st.keys.ok_or(AuthError::Refused(refusal::UNAUTHORIZED))?;
                        st.login_count += 1;
                        (st.runner_id, st.account_id, keys.signing_key, st.revoked)
                    };
                    if login.runner_id != runner_id {
                        return Err(AuthError::Refused(refusal::UNAUTHORIZED));
                    }
                    login
                        .verify(&signing_key, context)
                        .map_err(|_| AuthError::Refused(refusal::UNAUTHORIZED))?;
                    if revoked {
                        return Err(AuthError::Refused(refusal::REVOKED));
                    }
                    Ok(Authenticated {
                        identity: RunnerIdentity {
                            runner_id,
                            account_id,
                        },
                        instance_id: login.instance_id,
                    })
                }
            }
        })
    }

    fn seen<'a>(
        &'a self,
        _identity: RunnerIdentity,
        _sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>> {
        let revoked = self.is_revoked();
        Box::pin(async move { Ok(!revoked) })
    }

    fn revoke(&self, _identity: RunnerIdentity) -> BoxFuture<'_, Result<bool, AuthError>> {
        self.inner.lock().unwrap().revoked = true;
        Box::pin(async { Ok(true) })
    }
}

async fn bind_test_port() -> TcpListener {
    for port in 19360u16..=19399 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return listener;
        }
    }
    TcpListener::bind(("127.0.0.1", 0)).await.unwrap()
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn install_sh_end_to_end_lifecycle_secret_redaction_and_prune() {
    let image = runner_image().to_owned();
    let suffix = Uuid::now_v7().simple().to_string();
    let temp_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("d2d-69-{suffix}"));
    fs::create_dir_all(&temp_dir).unwrap();

    let container_name = format!("d2d-69-runner-{suffix}");
    let volume_name = format!("d2d-69-vol-{suffix}");
    let _cleanup = DockerCleanup {
        container: container_name.clone(),
        volume: volume_name.clone(),
        temp_dir: temp_dir.clone(),
    };

    // Start TLS front + in-memory server (no Postgres needed in `just test-integration`).
    let tls_listener = bind_test_port().await;
    let tls_port = tls_listener.local_addr().unwrap().port();
    let public_url = format!("https://localhost:{tls_port}");

    let runner_id = Uuid::now_v7();
    let account_id = Uuid::now_v7();
    let pairing_str = PairingCode::parse("7Q2M-0XKD-93TB").unwrap().to_string();
    let auth = MemoryRunnerAuth::new(public_url.clone(), &pairing_str, runner_id, account_id);

    let internal_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = support::config(&[
        ("D2D_PUBLIC_URL", &public_url),
        ("D2D_RUNNER_IMAGE", &image),
    ]);
    let mut state = AppState::new(no_database(), config);
    state.runners = Runners::new(auth.clone());
    let server = serve(state, Router::new(), internal_listener).await;

    let authority = Authority::new();
    authority
        .front("localhost", tls_listener, server.address)
        .await;
    let ca_file = temp_dir.join("ca.pem");
    fs::write(&ca_file, authority.pem()).unwrap();

    // Fetch rendered /install.sh from the server.
    let app = app::router(server.state.clone());
    let resp = support::get(&app, "/install.sh").await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let script = support::text(resp).await;
    let install_sh = temp_dir.join("install.sh");
    fs::write(&install_sh, script).unwrap();

    // Seed fake `codex` binary in the test volume so no internet or paid OpenAI key is needed.
    let seed = Command::new("docker")
        .args([
            "run",
            "--rm",
            "--user",
            "0",
            "--entrypoint",
            "/bin/sh",
            "--mount",
            &format!("type=volume,src={volume_name},dst=/var/lib/data2dash"),
            &image,
            "-c",
            r#"set -eu
             /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash || true
             mkdir -p /var/lib/data2dash/agent/bin /var/lib/data2dash/agent/home
             cat <<'EOF' > /var/lib/data2dash/agent/bin/codex
#!/bin/sh
if [ "$1" = login ] && [ "$2" = --with-api-key ]; then
  IFS= read -r key
  test -n "$key"
  exit 0
fi
if [ "$1" = login ] && [ "$2" = status ]; then
  echo 'Logged in using API key'
  exit 0
fi
if [ "$1" = exec ]; then
  echo 'OK'
  exit 0
fi
exit 0
EOF
             chown 10002:10002 /var/lib/data2dash/agent/bin/codex
             chmod 0700 /var/lib/data2dash/agent/bin/codex"#,
        ])
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "seed failed: {}",
        String::from_utf8_lossy(&seed.stderr)
    );

    let api_key = "sk-openai-e2e-test-secret-value";
    let key_file = temp_dir.join("openai.key");
    fs::write(&key_file, format!("{api_key}\n")).unwrap();
    fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).unwrap();

    let cfg_dir = temp_dir.join("cfg");
    let bin_dir = temp_dir.join("bin");
    let cli_path = bin_dir.join("data2dash");

    // 1. Run install.sh non-interactively.
    let install_sh_c = install_sh.clone();
    let cfg_dir_c = cfg_dir.clone();
    let bin_dir_c = bin_dir.clone();
    let ca_file_c = ca_file.clone();
    let key_file_c = key_file.clone();
    let pairing_c = pairing_str.clone();
    let volume_c = volume_name.clone();
    let container_c = container_name.clone();

    let install_out = tokio::task::spawn_blocking(move || {
        Command::new("/bin/sh")
            .arg(&install_sh_c)
            .args([
                "--non-interactive",
                "--pairing-code",
                &pairing_c,
                "--agent",
                "codex",
                "--auth",
                "api-key",
                "--api-key-file",
                key_file_c.to_str().unwrap(),
                "--cpus",
                "2",
                "--memory",
                "4",
                "--volume",
                &volume_c,
                "--name",
                &container_c,
            ])
            .env("D2D_SKIP_PULL", "1")
            .env("D2D_DOCKER_NETWORK", "host")
            .env("D2D_CONFIG_DIR", &cfg_dir_c)
            .env("D2D_BIN_DIR", &bin_dir_c)
            .env("SSL_CERT_FILE", &ca_file_c)
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert!(
        install_out.status.success(),
        "install.sh failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&install_out.stdout),
        String::from_utf8_lossy(&install_out.stderr)
    );
    assert!(cli_path.is_file(), "data2dash CLI was not installed");

    // Wait until runner is online on the server.
    let wait_online = || async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while server.state.runners.get(runner_id).is_none() {
            assert!(tokio::time::Instant::now() < deadline, "runner not online");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    wait_online().await;
    assert_eq!(auth.login_count(), 1);

    // 2. Verify no API key or pairing code in docker inspect, logs, stdout/stderr, or runner.env.
    let inspect = Command::new("docker")
        .args(["inspect", &container_name])
        .output()
        .unwrap();
    let logs = Command::new("docker")
        .args(["logs", &container_name])
        .output()
        .unwrap();
    let env_file = fs::read_to_string(cfg_dir.join("runner.env")).unwrap();
    for haystack in [
        String::from_utf8_lossy(&inspect.stdout).into_owned(),
        String::from_utf8_lossy(&logs.stdout).into_owned(),
        String::from_utf8_lossy(&logs.stderr).into_owned(),
        String::from_utf8_lossy(&install_out.stdout).into_owned(),
        String::from_utf8_lossy(&install_out.stderr).into_owned(),
        env_file,
    ] {
        assert!(!haystack.contains(api_key), "API key leaked: {haystack}");
        assert!(
            !haystack.contains(&pairing_str),
            "pairing code leaked: {haystack}"
        );
    }

    // 3. Verify `data2dash status`, `data2dash stop`, and `data2dash start` (reconnects without re-pairing).
    let run_cli = |args: Vec<String>, stdin_text: Option<String>| {
        let cli_path = cli_path.clone();
        let cfg_dir = cfg_dir.clone();
        let ca_file = ca_file.clone();
        tokio::task::spawn_blocking(move || {
            let mut cmd = Command::new(&cli_path);
            cmd.args(&args)
                .env("D2D_CONFIG_DIR", &cfg_dir)
                .env("D2D_SKIP_PULL", "1")
                .env("SSL_CERT_FILE", &ca_file)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if stdin_text.is_some() {
                cmd.stdin(Stdio::piped());
            } else {
                cmd.stdin(Stdio::null());
            }
            let mut child = cmd.spawn().unwrap();
            if let Some(txt) = stdin_text {
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(txt.as_bytes())
                    .unwrap();
            }
            child.wait_with_output().unwrap()
        })
    };

    let status_out = run_cli(vec!["status".into()], None).await.unwrap();
    assert!(status_out.status.success());
    assert!(String::from_utf8_lossy(&status_out.stdout).contains(r#""state":"online""#));

    let stop_out = run_cli(vec!["stop".into()], None).await.unwrap();
    assert!(stop_out.status.success());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.state.runners.get(runner_id).is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "runner stayed online after stop"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        Command::new("docker")
            .args(["volume", "inspect", &volume_name])
            .output()
            .unwrap()
            .status
            .success()
    );

    let start_out = run_cli(vec!["start".into()], None).await.unwrap();
    assert!(
        start_out.status.success(),
        "data2dash start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );
    wait_online().await;
    assert_eq!(auth.login_count(), 2);

    // 4. `stop --prune` without matching confirmation deletes nothing.
    let bad_prune = run_cli(
        vec!["stop".into(), "--prune".into()],
        Some("wrong-name\n".into()),
    )
    .await
    .unwrap();
    assert!(!bad_prune.status.success());
    assert!(cfg_dir.join("runner.env").exists());
    assert!(
        Command::new("docker")
            .args(["volume", "inspect", &volume_name])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!auth.is_revoked());

    // 5. `stop --prune --yes` revokes on platform, deletes container + volume + config.
    let prune_out = run_cli(vec!["stop".into(), "--prune".into(), "--yes".into()], None)
        .await
        .unwrap();
    assert!(
        prune_out.status.success(),
        "stop --prune --yes failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&prune_out.stdout),
        String::from_utf8_lossy(&prune_out.stderr)
    );

    assert!(
        auth.is_revoked(),
        "runner {runner_id} was not revoked on platform"
    );
    assert!(
        !Command::new("docker")
            .args(["container", "inspect", &container_name])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !Command::new("docker")
            .args(["volume", "inspect", &volume_name])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!cfg_dir.join("runner.env").exists());
}
