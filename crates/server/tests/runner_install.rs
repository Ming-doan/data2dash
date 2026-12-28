//! Server installer script routes, preflight checks, and runner self-revocation.

mod runner_support;
mod support;

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, time::Duration};

use axum::{
    body::Body,
    http::{Request, StatusCode, header::CONTENT_TYPE},
};
use data2dash_runner::{
    client::GaveUp,
    layout::DataLayout,
    wizard::pair::{LivePlatformClient, PlatformClient},
};
use data2dash_server::{app, state::AppState};
use runner_support::{
    browser::{self, next_event},
    pairing::{Owner, run, start},
};
use serde_json::json;
use sqlx::PgPool;
use support::folder::TestFolder;
use tokio::time::timeout;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("{prefix}-{}", Uuid::now_v7().simple()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[sqlx::test]
async fn install_scripts_are_public_and_rendered_with_origin_and_pinned_image(db: PgPool) {
    let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let config = support::config(&[
        ("D2D_RUNNER_IMAGE", "ghcr.io/example/data2dash-runner:1.2.3"),
        ("D2D_RUNNER_IMAGE_DIGEST", digest),
    ]);
    let app = app::router(AppState::new(db, config));

    for path in ["/install.sh", "/install.ps1"] {
        let response = support::get(&app, path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            response.headers().get(CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8",
            "{path}"
        );
        let body = support::text(response).await;
        assert!(
            body.contains(support::PUBLIC_URL),
            "{path} missing public origin"
        );
        assert!(
            body.contains(&format!("ghcr.io/example/data2dash-runner@{digest}")),
            "{path} missing pinned runner image"
        );
        assert!(!body.contains("__D2D_SERVER_URL__"), "{path}");
        assert!(!body.contains("__D2D_RUNNER_IMAGE__"), "{path}");
    }

    let head = support::send(
        &app,
        "198.51.100.1",
        Request::head("/install.sh").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(head.status(), StatusCode::OK);
}

#[sqlx::test]
async fn rendered_install_sh_passes_syntax_check_and_preflight_rejections(db: PgPool) {
    let app = app::router(support::state(db));
    let response = support::get(&app, "/install.sh").await;
    assert_eq!(response.status(), StatusCode::OK);
    let script = support::text(response).await;

    let dir = TempDir::new("preflight");
    let script_path = dir.0.join("install.sh");
    fs::write(&script_path, &script).unwrap();

    // 1. POSIX sh syntax check.
    let syntax = Command::new("sh")
        .arg("-n")
        .arg(&script_path)
        .output()
        .unwrap();
    assert!(
        syntax.status.success(),
        "sh -n failed: {}",
        String::from_utf8_lossy(&syntax.stderr)
    );

    let clean_home = dir.0.join("home");
    let clean_cfg = dir.0.join("cfg");
    let clean_bin = dir.0.join("bin");
    fs::create_dir_all(&clean_home).unwrap();

    let assert_nothing_created = || {
        assert!(
            !clean_cfg.exists(),
            "config dir must not be created on preflight failure"
        );
        assert!(
            !clean_bin.exists(),
            "bin dir must not be created on preflight failure"
        );
        assert_eq!(fs::read_dir(&clean_home).unwrap().count(), 0);
    };

    // 2. Reject missing Docker before changing anything.
    let empty_bin = dir.0.join("empty-path");
    fs::create_dir_all(&empty_bin).unwrap();
    let missing_docker = Command::new("/bin/sh")
        .arg(&script_path)
        .env_clear()
        .env("PATH", format!("{}:/bin:/usr/bin", empty_bin.display()))
        .env("HOME", &clean_home)
        .env("D2D_CONFIG_DIR", &clean_cfg)
        .env("D2D_BIN_DIR", &clean_bin)
        .output()
        .unwrap();
    // If /usr/bin/docker exists in PATH, test with a shadowed empty PATH containing basic POSIX tools.
    if !missing_docker.status.success()
        && String::from_utf8_lossy(&missing_docker.stderr).contains("Docker is not installed")
    {
        assert_nothing_created();
    } else {
        // Build a minimal PATH with symlinks to sh/printf/awk/sed/command without docker.
        let no_docker_path = dir.0.join("no-docker-bin");
        fs::create_dir_all(&no_docker_path).unwrap();
        for tool in ["sh", "printf", "awk", "sed", "cat", "grep"] {
            for candidate in [format!("/usr/bin/{tool}"), format!("/bin/{tool}")] {
                let p = PathBuf::from(&candidate);
                if p.exists() {
                    let _ = std::os::unix::fs::symlink(&p, no_docker_path.join(tool));
                    break;
                }
            }
        }
        let out = Command::new("/bin/sh")
            .arg(&script_path)
            .env_clear()
            .env("PATH", &no_docker_path)
            .env("HOME", &clean_home)
            .env("D2D_CONFIG_DIR", &clean_cfg)
            .env("D2D_BIN_DIR", &clean_bin)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("Docker is not installed"), "{stderr}");
        assert!(stderr.contains("docs.docker.com"), "{stderr}");
        assert_nothing_created();
    }

    // 3. Reject < 4 GB RAM before changing anything.
    let mock_bin = dir.0.join("mock-bin");
    fs::create_dir_all(&mock_bin).unwrap();
    let mock_docker = mock_bin.join("docker");
    fs::write(
        &mock_docker,
        "#!/bin/sh\nif [ \"$1\" = info ]; then echo '2147483648 4'; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&mock_docker, fs::Permissions::from_mode(0o755)).unwrap();

    let low_mem = Command::new("/bin/sh")
        .arg(&script_path)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", mock_bin.display()))
        .env("HOME", &clean_home)
        .env("D2D_CONFIG_DIR", &clean_cfg)
        .env("D2D_BIN_DIR", &clean_bin)
        .output()
        .unwrap();
    assert!(!low_mem.status.success());
    let stderr = String::from_utf8_lossy(&low_mem.stderr);
    assert!(stderr.contains("at least 4 GB"), "{stderr}");
    assert!(stderr.contains("docs.docker.com"), "{stderr}");
    assert_nothing_created();

    // 4. Reject --api-key CLI arg immediately.
    let bad_arg = Command::new("/bin/sh")
        .arg(&script_path)
        .arg("--api-key=sk-secret")
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", mock_bin.display()))
        .env("HOME", &clean_home)
        .env("D2D_CONFIG_DIR", &clean_cfg)
        .env("D2D_BIN_DIR", &clean_bin)
        .output()
        .unwrap();
    assert!(!bad_arg.status.success());
    assert!(String::from_utf8_lossy(&bad_arg.stderr).contains("never pass an API key"));
    assert_nothing_created();
}

#[sqlx::test]
async fn runner_can_revoke_itself_over_websocket(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let mut browser = browser::open(&server, owner.account_id).await;
    let (runner_id, code) = owner.create().await;

    let data_dir = TestFolder::new();
    let layout = DataLayout::init(&data_dir, None).unwrap();
    let addr = data2dash_runner::connect::ServerAddress::parse(&format!(
        "http://127.0.0.1:{}",
        server.address.port()
    ))
    .unwrap();

    // Pair using LivePlatformClient.
    let paired = LivePlatformClient
        .pair_once(addr.clone(), layout.clone(), code.to_string())
        .await
        .unwrap();
    assert_eq!(paired.runner_id, runner_id);

    // Wait for online + offline events from initial pairing connection.
    let first = next_event(&mut browser).await;
    assert_eq!(first["runner_id"], json!(runner_id));
    let _ = next_event(&mut browser).await;

    // Now revoke self via RevokeSelf protocol request.
    LivePlatformClient
        .revoke_self(addr.clone(), layout.clone())
        .await
        .unwrap();

    let revoked_seen = timeout(Duration::from_secs(5), async {
        loop {
            let ev = next_event(&mut browser).await;
            if ev["status"] == "revoked" && ev["runner_id"] == json!(runner_id) {
                break;
            }
        }
    })
    .await;
    assert!(
        revoked_seen.is_ok(),
        "browser did not receive revoked event"
    );
    assert!(owner.list().await.is_empty());

    // Subsequent login attempt with the revoked identity is refused.
    let runner = run(&server, &data_dir, None);
    assert!(matches!(runner.gave_up().await, GaveUp::Revoked));
}
