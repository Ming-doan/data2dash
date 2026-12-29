//! The installer and the command `data2dash` against real Docker, with a fake Codex.

mod lab;
mod platform;
#[path = "../runner_support/mod.rs"]
mod runner_support;
#[path = "../support/mod.rs"]
mod support;
mod terminal;

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use lab::{BAD_KEY, CODE, GOOD_KEY, Lab, docker, exists, run, text};
use terminal::Terminal;

/// PowerShell 7.4 on Linux.
const POWERSHELL: &str = "mcr.microsoft.com/powershell@sha256:810c4f1e0c9d23022c3ec18c50a6205ee4b60766f1739d329b2948df1fd7d5b0";

/// Like `curl .. | sh`: the script comes through a pipe, so the answers come from the terminal.
const PIPED: &str = "cat install.sh | sh";

/// The owner and the mode of a file or a folder.
fn owner(path: &Path) -> (u32, u32, u32) {
    let file = fs::metadata(path).unwrap();
    (file.uid(), file.gid(), file.mode())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn a_person_installs_repairs_stops_and_deletes_a_runner() {
    let lab = Lab::new().await;
    let settings = lab.installer();
    let mut terminal = Terminal::start(&settings, PIPED);
    terminal.answer("Pairing code, such as", "0000-0000-0000");
    terminal.answer("Which AI program", "2");
    terminal.answer("How do you want to sign in", "1");
    terminal.answer("CPU cores [", "1");
    terminal.answer("Memory in GB [", "4");
    terminal.answer("Where should the runner keep its data?", "1");
    terminal.answer("Name of the volume [", &lab.name);
    terminal.answer("Name of the runner on this machine [", &lab.name);
    terminal.answer("Set it up like this?", "");
    terminal.answer("The pairing code is wrong", "");
    terminal.answer("Pairing code, such as", CODE);
    terminal.answer("(the input stays hidden):", BAD_KEY);
    terminal.answer("Try again?", "y");
    terminal.answer("(the input stays hidden):", GOOD_KEY);
    let status = terminal.finish();
    assert!(status.success(), "{}", terminal.screen);
    lab.wait_until_online();

    // The keys are nowhere, and the code is only on the screen where it was typed.
    let shown = docker(&["container", "inspect", &lab.name])
        + &text(&run(Command::new("docker").args(["logs", &lab.name]), ""))
        + &fs::read_to_string(lab.path("config/runner.env")).unwrap();
    for secret in [BAD_KEY, GOOD_KEY] {
        assert!(!terminal.screen.contains(secret), "{}", terminal.screen);
        assert!(!shown.contains(secret), "{shown}");
    }
    assert!(!shown.contains(CODE), "{shown}");

    // A second run keeps the pairing and the sign-in.
    let logins = lab.platform.login_count();
    let mut terminal = Terminal::start(&settings, PIPED);
    terminal.answer("Keep its pairing?", "");
    terminal.answer("Which AI program", "");
    terminal.answer("Keep the sign-in: OpenAI API key?", "");
    for question in ["CPU cores [", "Memory in GB [", "Where should", "volume ["] {
        terminal.answer(question, "");
    }
    terminal.answer("Name of the runner on this machine [", "");
    terminal.answer("Set it up like this?", "");
    let status = terminal.finish();
    assert!(status.success(), "{}", terminal.screen);
    assert!(terminal.screen.contains("The current sign-in works."));
    lab.wait_until_online();
    assert!(lab.platform.login_count() > logins);

    // The command knows the certificate, although its environment does not name it.
    let stopped = lab.data2dash(&["stop"], "");
    assert!(stopped.status.success(), "{}", text(&stopped));
    assert!(lab.container_id().ends_with("exited"));
    let started = lab.data2dash(&["start"], "");
    assert!(started.status.success(), "{}", text(&started));
    let status = text(&lab.data2dash(&["status"], ""));
    assert!(status.contains("Connection: online"), "{status}");
    assert!(status.contains("OpenAI API key"), "{status}");

    let refused = lab.data2dash(&["stop", "--prune"], "another name\n");
    assert!(!refused.status.success());
    assert!(lab.container_id().ends_with("running"));
    let pruned = lab.data2dash(&["stop", "--prune"], &format!("{}\n", lab.name));
    assert!(pruned.status.success(), "{}", text(&pruned));
    assert!(lab.platform.is_revoked(0));
    assert!(!exists("container", &lab.name));
    assert!(!exists("volume", &lab.name));
    assert!(!lab.is_configured());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn a_change_that_fails_leaves_the_runner_as_it_was() {
    let lab = Lab::new().await;
    let place = ["--name", &lab.name, "--volume", &lab.name];
    let installed = lab.install("code", "good", &place);
    assert!(installed.status.success(), "{}", text(&installed));
    let before = lab.container_id();
    let still_works = |what: &str| {
        assert_eq!(lab.container_id(), before, "{what}");
        assert!(!exists("container", &format!("{}-previous", lab.name)));
        let check = lab.data2dash(&["config", "--agent", "codex", "--non-interactive"], "");
        assert!(check.status.success(), "{what}: {}", text(&check));
    };

    let bad = lab.install("code", "bad", &[]);
    assert!(!bad.status.success());
    assert!(text(&bad).contains("The runner from before was not changed."));
    still_works("a repair with a bad key");

    let key = lab.path("bad");
    let bad = lab.data2dash(&["login", "--auth", "api-key", "--api-key-file", &key], "");
    assert!(!bad.status.success());
    still_works("a login with a bad key");

    // The stored key belongs to OpenAI and must not go to another address.
    let provider = [
        "--auth",
        "custom-provider",
        "--model",
        "x",
        "--non-interactive",
    ];
    let address = ["config", "--provider-url", "https://ai.example.com/v1"];
    let moved = lab.data2dash(&[&address[..], &provider].concat(), "");
    assert!(!moved.status.success());
    still_works("another address without a key");

    let mut update = lab.command(lab.folder.join("bin/data2dash"));
    update.env("D2D_SKIP_PULL", "0");
    let missing = run(update.args(["update", "--image", "localhost:1/none:1"]), "");
    assert!(text(&missing).contains("Nothing was changed."));
    still_works("an update to an image that cannot be loaded");

    // An image that starts, but is no runner.
    let broken = lab.data2dash(&["update", "--image", POWERSHELL], "");
    assert!(!broken.status.success());
    assert!(text(&broken).contains("The runner from before is back."));
    still_works("an update that does not get online");

    // With the newest image there can still be a newer AI program.
    let same = lab.data2dash(&["update", "--image", &lab.image], "");
    assert!(same.status.success(), "{}", text(&same));
    assert!(text(&same).contains("Codex is not updated here yet."));

    // What a crash in the middle of an update leaves.
    let set_aside = format!("{}-previous", lab.name);
    docker(&["stop", &lab.name]);
    docker(&["rename", &lab.name, &set_aside]);
    let started = lab.data2dash(&["start"], "");
    assert!(started.status.success(), "{}", text(&started));
    still_works("an interrupted update");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn a_move_that_fails_gives_the_new_place_back() {
    let lab = Lab::new().await;
    let installed = lab.install(
        "code",
        "good",
        &["--name", &lab.name, "--volume", &lab.name],
    );
    assert!(installed.status.success(), "{}", text(&installed));
    let settings = fs::read_to_string(lab.path("config/runner.env")).unwrap();
    let container = lab.container_id();
    let still_works = || {
        assert_eq!(lab.container_id(), container);
        assert_eq!(
            fs::read_to_string(lab.path("config/runner.env")).unwrap(),
            settings
        );
        assert!(!lab.platform.is_revoked(0));
        lab.wait_until_online();
        let check = lab.data2dash(&["config", "--agent", "codex", "--non-interactive"], "");
        assert!(check.status.success(), "{}", text(&check));
    };

    // The folder of a person, and one whose parent does not exist yet.
    let empty = lab.folder.join("empty");
    fs::create_dir(&empty).unwrap();
    fs::set_permissions(&empty, fs::Permissions::from_mode(0o750)).unwrap();
    let before = owner(&empty);
    let failed = lab.install("wrong-code", "good", &["--data-dir", &lab.path("new/deep")]);
    assert!(!failed.status.success());
    assert!(!lab.folder.join("new").exists(), "{}", text(&failed));
    // The folder hides the fake Codex of the image. Without this proxy, the runner would load the
    // real one and send the key to its vendor.
    let mut installer = lab.installer();
    installer
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("NO_PROXY", "localhost")
        .arg("install.sh")
        .args(lab.options("new-code", "good"));
    let failed = run(installer.args(["--data-dir", &lab.path("empty")]), "");
    assert!(!failed.status.success());
    assert!(text(&failed).contains("The runner from before was not changed."));
    assert_eq!(owner(&empty), before, "{}", text(&failed));
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    assert!(lab.platform.is_paired(1) && lab.platform.is_revoked(1));
    still_works();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn a_move_that_fails_late_says_what_is_left() {
    let lab = Lab::new().await;
    let installed = lab.install(
        "code",
        "good",
        &["--name", &lab.name, "--volume", &lab.name],
    );
    assert!(installed.status.success(), "{}", text(&installed));
    let container = lab.container_id();
    // The new runner signs in, but it does not get online.
    lab.platform.refuse_login(1);
    let volume = format!("{}-new", lab.name);
    let place = ["--volume", volume.as_str()];

    let failed = lab.install("new-code", "good", &place);
    let shown = text(&failed);
    assert!(!failed.status.success());
    assert!(shown.contains("The runner from before is back."), "{shown}");
    assert!(shown.contains("could not be revoked"), "{shown}");
    assert!(!exists("volume", &volume), "{shown}");
    assert_eq!(lab.container_id(), container);
    lab.wait_until_online();

    // A Docker that deletes no volume.
    let programs = lab.folder.join("programs");
    fs::create_dir(&programs).unwrap();
    let path = std::env::var("PATH").unwrap();
    let script = format!(
        "#!/bin/sh\n[ \"$1 $2\" != 'volume rm' ] || exit 1\nPATH='{path}' exec docker \"$@\"\n"
    );
    fs::write(programs.join("docker"), script).unwrap();
    fs::set_permissions(programs.join("docker"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut installer = lab.installer();
    installer.env("PATH", format!("{}:{path}", programs.display()));
    installer
        .arg("install.sh")
        .args(lab.options("new-code", "bad"));
    let failed = run(installer.args(place), "");
    let shown = text(&failed);
    assert!(shown.contains("The clean-up failed."), "{shown}");
    let command = format!("docker volume rm {volume}");
    assert!(shown.contains(&command), "{shown}");
    assert!(exists("volume", &volume));
    assert_eq!(lab.container_id(), container);
}

/// Moves the runner and closes the terminal when `text` is visible. Nobody sees the end then.
async fn close_the_terminal_during_a_move(
    lab: &Lab,
    settings: &Command,
    place: [&str; 2],
    text: &str,
    is_given_back: impl Fn() -> bool,
) {
    let container = lab.container_id();
    let mut options = lab.options("new-code", "good");
    options.extend(place.map(str::to_owned));
    // The shell in front gets the first signal, as the login shell of a connection does. Its end
    // is the second one, for the installer and docker.
    let command = format!("{PIPED} -s -- {}", options.join(" "));
    Terminal::start(settings, &command).close_at(text);

    let deadline = Instant::now() + Duration::from_secs(40);
    while !(is_given_back() && lab.platform.is_revoked(1)) {
        assert!(Instant::now() < deadline, "the new place is still there");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(lab.container_id(), container);
    assert!(!lab.platform.is_revoked(0));
    lab.wait_until_online();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn a_closed_terminal_gives_the_new_volume_back() {
    let lab = Lab::new().await;
    let place = ["--name", &lab.name, "--volume", &lab.name];
    let installed = lab.install("code", "good", &place);
    assert!(installed.status.success(), "{}", text(&installed));

    let volume = format!("{}-new", lab.name);
    close_the_terminal_during_a_move(
        &lab,
        &lab.installer(),
        ["--volume", &volume],
        "Starting the runner...",
        || !exists("volume", &volume),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn a_closed_terminal_gives_the_new_folder_back() {
    let lab = Lab::new().await;
    let place = ["--name", &lab.name, "--volume", &lab.name];
    let installed = lab.install("code", "good", &place);
    assert!(installed.status.success(), "{}", text(&installed));

    let empty = lab.folder.join("empty");
    fs::create_dir(&empty).unwrap();
    fs::set_permissions(&empty, fs::Permissions::from_mode(0o750)).unwrap();
    let before = owner(&empty);
    // The folder hides the fake Codex of the image. This proxy never answers, so the real one is
    // not loaded, and the installer waits.
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = lab.installer();
    settings
        .env(
            "HTTPS_PROXY",
            format!("http://{}", proxy.local_addr().unwrap()),
        )
        .env("NO_PROXY", "localhost");
    close_the_terminal_during_a_move(
        &lab,
        &settings,
        ["--data-dir", &lab.path("empty")],
        "Installing Codex",
        || {
            owner(&empty) == before
                && fs::read_dir(&empty).is_ok_and(|mut files| files.next().is_none())
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn what_others_made_is_not_touched() {
    let lab = Lab::new().await;
    let others = format!("{}-others", lab.name);
    docker(&["volume", "create", &others]);
    let marked = format!("{}-marked", lab.name);
    let label = "--label=data2dash.runner=another-installation";
    docker(&["volume", "create", label, &marked]);
    docker(&["create", "--name", &others, &lab.image]);
    // The folder of another installation.
    let theirs = lab.folder.join("theirs");
    fs::create_dir_all(theirs.join("projects")).unwrap();
    fs::write(theirs.join("projects/thesis.txt"), "a thesis").unwrap();
    let marker = "installation=another-installation\ncreated\n";
    fs::write(theirs.join(".data2dash-runner"), marker).unwrap();
    let theirs_path = theirs.to_str().unwrap();
    let photos = lab.folder.join("photos");
    fs::create_dir(&photos).unwrap();
    fs::write(photos.join("cat.jpg"), "a cat").unwrap();
    let before = (owner(&photos), owner(&photos.join("cat.jpg")));
    let container = docker(&["container", "inspect", &others]);

    let (photos_path, name) = (photos.to_str().unwrap(), lab.name.as_str());
    for place in [
        ["--name", &others, "--volume", name],
        ["--name", name, "--volume", &others],
        ["--name", name, "--volume", &marked],
        ["--name", name, "--data-dir", photos_path],
        ["--name", name, "--data-dir", theirs_path],
    ] {
        let refused = lab.install("code", "good", &place);
        assert!(!refused.status.success(), "{place:?}");
        assert!(text(&refused).contains("not"), "{}", text(&refused));
    }
    assert_eq!(docker(&["container", "inspect", &others]), container);
    assert_eq!(before, (owner(&photos), owner(&photos.join("cat.jpg"))));
    assert_eq!(fs::read_dir(&photos).unwrap().count(), 1);
    assert!(!lab.is_configured() && !lab.folder.join("bin").exists());

    // An empty folder is fine. Deleting the runner gives it back, with the files of others.
    let empty = lab.folder.join("empty");
    fs::create_dir(&empty).unwrap();
    let before = owner(&empty);
    let empty_path = empty.to_str().unwrap();
    let wrong = lab.install(
        "wrong-code",
        "good",
        &["--name", name, "--data-dir", empty_path],
    );
    assert!(
        text(&wrong).contains("The runner is not paired."),
        "{}",
        text(&wrong)
    );
    assert_ne!(owner(&empty).0, before.0, "the runner has the folder now");
    let mount = format!("type=bind,src={empty_path},dst=/folder");
    let write = [
        "--entrypoint",
        "/bin/sh",
        &lab.image,
        "-c",
        "echo mine >/folder/mine",
    ];
    let as_root = ["run", "--rm", "--user", "0:0", "--mount", &mount];
    docker(&[&as_root[..], &write].concat());

    let settings = lab.path("config/runner.env");
    let saved = fs::read_to_string(&settings).unwrap();
    fs::write(&settings, saved.replace(empty_path, theirs_path)).unwrap();
    let refused = lab.data2dash(&["stop", "--prune", "--yes"], "");
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(theirs.join("projects/thesis.txt").exists());
    fs::write(&settings, saved).unwrap();

    let pruned = lab.data2dash(&["stop", "--prune", "--yes"], "");
    assert!(pruned.status.success(), "{}", text(&pruned));
    assert_eq!(owner(&empty), before);
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(empty.join("mine")).unwrap(), "mine\n");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn deleting_a_runner_without_its_server_says_what_is_left_to_do() {
    let lab = Lab::new().await;
    let installed = lab.install(
        "code",
        "good",
        &["--name", &lab.name, "--volume", &lab.name],
    );
    assert!(installed.status.success(), "{}", text(&installed));
    docker(&["stop", &lab.name]);
    let settings = lab.path("config/runner.env");
    let nowhere = fs::read_to_string(&settings)
        .unwrap()
        .replace("https://localhost:", "https://localhost:1");
    fs::write(&settings, nowhere).unwrap();

    let pruned = lab.data2dash(&["stop", "--prune", "--yes"], "");

    assert!(pruned.status.success());
    assert!(text(&pruned).contains("Revoke it there, in the app."));
    assert!(!lab.platform.is_revoked(0));
    assert!(!exists("volume", &lab.name));
}

/// PowerShell for Linux in a container that reaches Docker. It shows that the script works, not
/// that it works on Windows.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker daemon"]
async fn the_powershell_installer_does_the_same() {
    let lab = Lab::new().await;
    let shell = format!("{}-pwsh", lab.name);
    let docker_program = String::from_utf8(run(Command::new("which").arg("docker"), "").stdout);
    let docker_program = fs::canonicalize(docker_program.unwrap().trim()).unwrap();
    let folder = lab.path("");
    docker(&[
        "run",
        "--detach",
        "--name",
        &shell,
        "--network=host",
        "--volume=/var/run/docker.sock:/var/run/docker.sock",
        &format!("--volume={}:/usr/bin/docker:ro", docker_program.display()),
        &format!("--volume={folder}:{folder}"),
        &format!("--workdir={folder}"),
        "--env=D2D_CONFIG_DIR=/tmp/config",
        "--env=D2D_BIN_DIR=/tmp/bin",
        "--env=D2D_DOCKER_NETWORK=host",
        "--env=D2D_SKIP_PULL=1",
        &format!("--env=SSL_CERT_FILE={}", lab.path("ca.pem")),
        POWERSHELL,
        "sleep",
        "600",
    ]);
    let pwsh = |arguments: &[&str]| {
        let mut command = Command::new("docker");
        command.args(["exec", &shell, "pwsh", "-NoProfile", "-File"]);
        run(command.args(arguments), "")
    };
    let install_with = |code: &str, key: &str, more: &[&str]| {
        let options = lab.options(code, key);
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        pwsh(&[&["install.ps1"], &options[..], more].concat())
    };
    let install = |key: &str, more: &[&str]| install_with("code", key, more);
    let command = "/tmp/bin/data2dash.ps1";

    let others = format!("{}-others", lab.name);
    let label = "--label=data2dash.runner=another-installation";
    docker(&["volume", "create", label, &others]);
    let refused = install("good", &["--name", &lab.name, "--volume", &others]);
    assert!(!refused.status.success());
    assert!(text(&refused).contains("was not made by this installation"));

    let installed = install("good", &["--name", &lab.name, "--volume", &lab.name]);
    assert!(installed.status.success(), "{}", text(&installed));
    lab.wait_until_online();
    let before = lab.container_id();
    assert!(!install("bad", &[]).status.success());
    let key = lab.path("bad");
    let login = [
        command,
        "login",
        "--auth",
        "api-key",
        "--api-key-file",
        &key,
    ];
    assert!(!pwsh(&login).status.success());
    let broken = pwsh(&[command, "update", "--image", POWERSHELL]);
    assert!(text(&broken).contains("The runner from before is back."));
    let same = pwsh(&[command, "update", "--image", &lab.image]);
    assert!(same.status.success(), "{}", text(&same));
    assert!(text(&same).contains("Codex is not updated here yet."));
    let volume = format!("{}-new", lab.name);
    let deep = lab.path("new/deep");
    for (code, place) in [
        ("wrong-code", ["--data-dir", &deep]),
        ("new-code", ["--volume", &volume]),
    ] {
        let failed = install_with(code, "bad", &place);
        assert!(!failed.status.success());
        assert!(!exists("volume", &volume), "{}", text(&failed));
        assert!(!lab.folder.join("new").exists(), "{}", text(&failed));
    }
    assert!(lab.platform.is_paired(1) && lab.platform.is_revoked(1));
    assert_eq!(lab.container_id(), before);
    let status = text(&pwsh(&[command, "status"]));
    assert!(status.contains("Connection: online"), "{status}");

    let pruned = pwsh(&[command, "stop", "--prune", "--yes"]);
    assert!(pruned.status.success(), "{}", text(&pruned));
    assert!(lab.platform.is_revoked(0));
    assert!(!exists("container", &lab.name) && !exists("volume", &lab.name));
}
