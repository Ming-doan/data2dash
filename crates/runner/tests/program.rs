//! The program as people start it, with its settings and its log.

use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use data2dash_protocol::{
    Handlers, Peer,
    limits::Timing,
    transport::{Frame, Transport, TransportError},
};
use data2dash_runner::{client::Status, health::HealthServer, identity::IdentityFiles};
use futures_util::{SinkExt, stream};
use tokio::sync::watch;
use uuid::Uuid;

const CODE: &str = "7Q2M-0XKD-93TB";

/// A new folder that is removed at the end.
struct TestFolder(PathBuf);

impl TestFolder {
    fn new() -> Self {
        let name = Uuid::now_v7().to_string();
        Self(PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name))
    }

    fn new_socket_dir() -> Self {
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let root = if base.as_os_str().len() > 50 {
            PathBuf::from("/tmp")
        } else {
            base
        };
        Self(root.join(format!("d2d-p-{:x}", fastrand::u64(..))))
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Nothing listens on the port of the address.
fn program(folder: &TestFolder, code: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_data2dash-runner"));
    command
        .env_clear()
        .env("D2D_SERVER_URL", "http://127.0.0.1:9")
        .env("D2D_DATA_DIR", &folder.0)
        .env("D2D_PAIRING_CODE", code);
    command
}

/// The log of a start that must fail.
fn failure(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(!output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn the_log_shows_the_fingerprint_and_no_secret() {
    let folder = TestFolder::new();
    let mut child = program(&folder, CODE)
        .env("D2D_LOG", "trace")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut log = String::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        log += &line.unwrap();
        // It could not reach the server, so it has gone through the whole start.
        if log.contains("cannot connect") {
            break;
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();

    let identity = IdentityFiles::open(&folder.0).unwrap().identity().unwrap();
    assert!(log.contains(&identity.public().fingerprint()), "{log}");
    let keys = fs::read_to_string(folder.0.join("identity.json")).unwrap();
    let keys: serde_json::Value = serde_json::from_str(&keys).unwrap();
    for secret in [
        CODE,
        &CODE.replace('-', ""),
        keys["signing_key"].as_str().unwrap(),
        keys["sealing_key"].as_str().unwrap(),
    ] {
        assert!(!log.contains(secret), "{log}");
    }

    let secret_key_bytes = fs::read(folder.0.join("secrets/secrets.key")).unwrap();
    assert_eq!(secret_key_bytes.len(), 32);
    let key_b64 = STANDARD.encode(&secret_key_bytes);
    let key_hex: String = secret_key_bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(!log.contains(&key_b64), "{log}");
    assert!(!log.contains(&key_hex), "{log}");
}

fn dummy_peer() -> Peer {
    let transport = Transport::new(
        futures_util::sink::drain::<Frame>().sink_map_err(|_| TransportError::Lost),
        stream::pending(),
    );
    let (peer, _conn) = Peer::new(transport, 1, Arc::new(Handlers::new()), Timing::default());
    peer
}

#[tokio::test]
async fn health_subcommand_reports_offline_and_online_states() {
    let folder = TestFolder::new_socket_dir();
    let sock = folder.0.join("health.sock");

    // 1. Unreachable socket exits 1.
    let missing = tokio::process::Command::new(env!("CARGO_BIN_EXE_data2dash-runner"))
        .arg("health")
        .env_clear()
        .env("D2D_HEALTH_SOCKET", &sock)
        .output()
        .await
        .unwrap();
    assert!(!missing.status.success());

    // 2. Connecting exits 1, Online exits 0, Offline exits 1.
    let (tx, rx) = watch::channel(Status::Connecting);
    let _server = HealthServer::bind(&sock, rx, "fp-prog-test".to_owned()).unwrap();

    let run_check = || async {
        tokio::process::Command::new(env!("CARGO_BIN_EXE_data2dash-runner"))
            .arg("health")
            .env_clear()
            .env("D2D_HEALTH_SOCKET", &sock)
            .output()
            .await
            .unwrap()
    };

    let out = run_check().await;
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(r#""state":"connecting""#), "{stdout}");

    tx.send_replace(Status::Online(dummy_peer()));
    let out = run_check().await;
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(r#""state":"online""#), "{stdout}");

    tx.send_replace(Status::Offline);
    let out = run_check().await;
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(r#""state":"offline""#), "{stdout}");
}

#[test]
fn wrong_settings_and_damaged_files_are_explained() {
    let folder = TestFolder::new();

    let no_code = failure(&mut program(&folder, ""));
    assert!(no_code.contains("set D2D_PAIRING_CODE"), "{no_code}");
    let wrong_code = failure(&mut program(&folder, "7Q2M-0XKD"));
    assert!(wrong_code.contains("D2D_PAIRING_CODE is not valid"));
    assert!(!wrong_code.contains("7Q2M-0XKD "), "{wrong_code}");
    let no_folder = failure(program(&folder, CODE).env_remove("D2D_DATA_DIR"));
    assert!(no_folder.contains("D2D_DATA_DIR is required"));

    let file = folder.0.join("identity.json");
    let content = fs::read(&file).unwrap();
    fs::write(&file, &content[..content.len() / 2]).unwrap();
    let damaged = failure(&mut program(&folder, CODE));
    assert!(damaged.contains("identity.json is damaged"), "{damaged}");
    assert_eq!(fs::read(&file).unwrap(), content[..content.len() / 2]);
}
