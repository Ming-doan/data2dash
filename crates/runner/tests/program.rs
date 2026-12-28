//! The program as people start it, with its settings and its log.

use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Stdio},
};

use data2dash_runner::identity::IdentityFiles;
use uuid::Uuid;

const CODE: &str = "7Q2M-0XKD-93TB";

/// A new folder that is removed at the end.
struct TestFolder(PathBuf);

impl TestFolder {
    fn new() -> Self {
        let name = Uuid::now_v7().to_string();
        Self(PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name))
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
