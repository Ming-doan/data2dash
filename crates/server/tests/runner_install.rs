//! The installers as the server sends them, and what they check before they change anything. The
//! tests in `runner_install_docker` run them to the end.

mod runner_support;
mod support;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Output, Stdio},
    time::Duration,
};

use axum::http::{StatusCode, header::CONTENT_TYPE};
use data2dash_runner::{
    client::GaveUp,
    layout::DataLayout,
    wizard::pair::{LivePlatformClient, PlatformClient},
};
use data2dash_server::{app, state::AppState};
use runner_support::{
    browser::{self, next_event},
    no_database,
    pairing::{Owner, run, start},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use support::folder::TestFolder;
use tokio::time::timeout;

const IMAGE: &str = "ghcr.io/example/data2dash-runner@sha256:0123";

/// What the server sends at `path`.
async fn download(path: &str, image: &str) -> String {
    let config = support::config(&[("D2D_RUNNER_IMAGE", image)]);
    let app = app::router(AppState::new(no_database(), config));
    let response = support::get(&app, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    support::text(response).await
}

/// Runs the installer where `docker` is this script, and nothing else of the machine is found.
fn install(folder: &TestFolder, script: &str, docker: &str, arguments: &[&str]) -> Output {
    let programs = folder.join("programs");
    fs::create_dir_all(&programs).unwrap();
    if !docker.is_empty() {
        let program = programs.join("docker");
        fs::write(&program, format!("#!/bin/sh\n{docker}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for tool in ["cat", "sed", "grep"] {
        let _ = std::os::unix::fs::symlink(format!("/bin/{tool}"), programs.join(tool));
    }
    let path = folder.join("install.sh");
    fs::write(&path, script).unwrap();
    Command::new("/bin/sh")
        .arg(&path)
        .arg("--non-interactive")
        .args(arguments)
        .env_clear()
        .env("PATH", &programs)
        .env("HOME", folder.join("home"))
        .env("D2D_BIN_DIR", folder.join("bin"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[tokio::test]
async fn both_installers_name_this_server_its_runner_image_and_their_checksum() {
    for name in ["install.sh", "install.ps1"] {
        let script = download(&format!("/{name}"), IMAGE).await;
        assert!(script.contains(support::PUBLIC_URL), "{name}");
        assert!(script.contains(IMAGE), "{name}");
        assert!(!script.contains("__D2D"), "{name} has an empty place");

        let digest = Sha256::digest(&script);
        let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let checksum = download(&format!("/{name}.sha256"), IMAGE).await;
        assert_eq!(checksum, format!("{digest}  {name}\n"));
    }
}

/// `data2dash update` reads the image from this line of the installer.
#[tokio::test]
async fn the_image_is_on_the_line_that_update_reads() {
    let shell = download("/install.sh", IMAGE).await;
    let line = format!("IMAGE=${{D2D_RUNNER_IMAGE:-{IMAGE}}}");
    assert_eq!(shell.lines().filter(|found| *found == line).count(), 1);

    let powershell = download("/install.ps1", IMAGE).await;
    let line = format!(
        "$Image = if ($env:D2D_RUNNER_IMAGE) {{ $env:D2D_RUNNER_IMAGE }} else {{ '{IMAGE}' }}"
    );
    let lines = powershell.lines().map(str::trim);
    assert_eq!(lines.filter(|found| *found == line).count(), 1);
}

#[tokio::test]
async fn the_help_is_the_one_of_the_installer() {
    let folder = TestFolder::new();
    let script = download("/install.sh", IMAGE).await;
    let output = install(&folder, &script, "", &["--help"]);
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());
    assert!(help.contains("--pairing-code-file FILE"), "{help}");
}

#[tokio::test]
async fn the_installer_stops_before_it_changes_anything() {
    let script = download("/install.sh", IMAGE).await;
    let without_image = download("/install.sh", " ").await;
    let small = "[ $1 = info ] && echo 4 2147483648";
    let cases = [
        (&script, "", vec![], "Docker is not installed"),
        (&script, "exit 1", vec![], "Docker does not answer"),
        (&script, small, vec![], "needs 4 GB of memory"),
        (&script, small, vec!["--api-key=x"], "Use --api-key-file"),
        (&script, small, vec!["--pairing-code"], "needs a value"),
        (&without_image, small, vec![], "has to set D2D_RUNNER_IMAGE"),
    ];
    for (script, docker, arguments, reason) in cases {
        let folder = TestFolder::new();
        let output = install(&folder, script, docker, &arguments);
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{reason}");
        assert!(message.contains(reason), "{reason}: {message}");
        assert!(!folder.join("home").exists() && !folder.join("bin").exists());
    }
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

#[sqlx::test]
async fn install_guide_includes_native_linux_metadata_only_when_configured(db: PgPool) {
    let token = "runner-install-guide-token";
    let _user_id = support::accounts::sign_in(&db, token).await;
    let cookie = support::accounts::cookie(token);

    let unconfigured = support::accounts::Api::with(AppState::new(
        db.clone(),
        support::config(&[("D2D_RUNNER_IMAGE", IMAGE)]),
    ));
    let res = unconfigured
        .get("/api/v1/runners/install-guide", &cookie)
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = support::json(res).await;
    assert_eq!(body["has_runner_image"], true);
    assert!(body["native_linux"].is_null());

    let configured = support::accounts::Api::with(AppState::new(
        db,
        support::config(&[
            ("D2D_RUNNER_IMAGE", IMAGE),
            (
                "D2D_RUNNER_PACKAGES_URL",
                "https://github.com/Ming-doan/data2dash/releases/download/v0.2.0/",
            ),
            ("D2D_RUNNER_VERSION", "0.2.0"),
        ]),
    ));
    let res = configured
        .get("/api/v1/runners/install-guide", &cookie)
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = support::json(res).await;
    assert_eq!(body["native_linux"]["version"], "0.2.0");
    assert_eq!(
        body["native_linux"]["checksums_url"],
        "https://github.com/Ming-doan/data2dash/releases/download/v0.2.0/SHA256SUMS"
    );
    assert_eq!(
        body["native_linux"]["deb_amd64_url"],
        "https://github.com/Ming-doan/data2dash/releases/download/v0.2.0/data2dash-runner_0.2.0-1_amd64.deb"
    );
    assert_eq!(
        body["native_linux"]["rpm_arm64_url"],
        "https://github.com/Ming-doan/data2dash/releases/download/v0.2.0/data2dash-runner-0.2.0-1.aarch64.rpm"
    );
    assert_eq!(
        body["native_linux"]["attestation_repo"],
        "Ming-doan/data2dash"
    );
}
