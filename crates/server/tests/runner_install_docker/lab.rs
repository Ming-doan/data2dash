//! A server, a runner image with a fake Codex, and everything that a test makes in Docker.

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

use axum::Router;
use data2dash_server::{app, features::runners::Runners, state::AppState};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::{
    platform::MemoryRunnerAuth,
    runner_support::{TestServer, net::Authority, no_database, serve},
    support::{self, folder::TestFolder},
};

pub const CODE: &str = "7Q2M-0XKD-93TB";
/// For a second runner.
pub const NEW_CODE: &str = "4H8N-1PWC-62RF";
pub const GOOD_KEY: &str = "fake-good-key";
pub const BAD_KEY: &str = "fake-bad-key";

/// Runs a command to its end.
pub fn run(command: &mut Command, stdin: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that reads nothing can be gone already.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

/// Both streams, for messages and for searches.
pub fn text(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    format!("{stdout}{}", String::from_utf8_lossy(&output.stderr))
}

/// `docker` with these arguments, and what it prints. It must succeed.
pub fn docker(arguments: &[&str]) -> String {
    let output = run(Command::new("docker").args(arguments), "");
    assert!(output.status.success(), "{arguments:?}: {}", text(&output));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn exists(kind: &str, name: &str) -> bool {
    let inspect = &mut Command::new("docker");
    run(inspect.args([kind, "inspect", name]), "")
        .status
        .success()
}

fn runner_image() -> &'static str {
    static IMAGE: OnceLock<String> = OnceLock::new();
    IMAGE.get_or_init(|| {
        if let Ok(image) = std::env::var("D2D_TEST_RUNNER_IMAGE") {
            return image;
        }
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let dockerfile = format!("{root}/deploy/docker/runner/Dockerfile");
        let tag = "data2dash-runner:installer-test";
        docker(&["build", "--file", &dockerfile, "--tag", tag, root]);
        tag.to_owned()
    })
}

/// One test. Its name is part of every name in Docker, and dropping it removes all of them.
pub struct Lab {
    pub name: String,
    pub folder: TestFolder,
    pub image: String,
    pub server: TestServer,
    pub platform: MemoryRunnerAuth,
}

impl Lab {
    /// The server is reached over TLS with a certificate that only the test knows.
    pub async fn new() -> Self {
        let name = format!("d2d-69-{}", Uuid::now_v7().simple());
        let folder = TestFolder::new();
        let image = format!("{name}:codex");
        let program = "/var/lib/data2dash/agent/bin/codex";
        let dockerfile = format!(
            "FROM {}\nCOPY --chown=10002:10002 --chmod=0700 codex.sh {program}\n",
            runner_image()
        );
        let context = folder.join("image");
        fs::create_dir(&context).unwrap();
        fs::write(context.join("Dockerfile"), dockerfile).unwrap();
        fs::write(context.join("codex.sh"), include_str!("codex.sh")).unwrap();
        docker(&["build", "--tag", &image, context.to_str().unwrap()]);

        let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://localhost:{}", front.local_addr().unwrap().port());
        let platform = MemoryRunnerAuth::new(url.clone(), &[CODE, NEW_CODE]);
        let config = support::config(&[("D2D_PUBLIC_URL", &url), ("D2D_RUNNER_IMAGE", &image)]);
        let mut state = AppState::new(no_database(), config);
        state.runners = Runners::new(platform.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = serve(state, Router::new(), listener).await;
        let authority = Authority::new();
        authority.front("localhost", front, server.address).await;

        let app = app::router(server.state.clone());
        for script in ["install.sh", "install.ps1"] {
            let answer = support::get(&app, &format!("/{script}")).await;
            fs::write(folder.join(script), support::text(answer).await).unwrap();
        }
        fs::write(folder.join("ca.pem"), authority.pem()).unwrap();
        fs::write(folder.join("code"), CODE).unwrap();
        fs::write(folder.join("new-code"), NEW_CODE).unwrap();
        fs::write(folder.join("wrong-code"), "0000-0000-0000\n").unwrap();
        fs::write(folder.join("good"), format!("{GOOD_KEY}\n")).unwrap();
        fs::write(folder.join("bad"), BAD_KEY).unwrap();
        Self {
            name,
            folder,
            image,
            server,
            platform,
        }
    }

    pub fn path(&self, name: &str) -> String {
        self.folder.join(name).to_str().unwrap().to_owned()
    }

    /// A command in the folder of the test, with the settings that keep it away from the
    /// runner of the person who runs the tests.
    pub fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .current_dir(&*self.folder)
            .env("D2D_CONFIG_DIR", self.folder.join("config"))
            .env("D2D_BIN_DIR", self.folder.join("bin"))
            .env("D2D_DOCKER_NETWORK", "host")
            .env("D2D_SKIP_PULL", "1");
        command
    }

    /// The installer, with the certificate of the server.
    pub fn installer(&self) -> Command {
        let mut command = self.command("sh");
        command.env("SSL_CERT_FILE", self.folder.join("ca.pem"));
        command
    }

    /// The options of an installation without questions.
    pub fn options(&self, code: &str, key: &str) -> Vec<String> {
        let (code, key) = (self.path(code), self.path(key));
        let mut options = vec!["--non-interactive", "--agent", "codex", "--auth", "api-key"];
        options.extend(["--cpus", "1", "--memory", "4"]);
        options.extend(["--pairing-code-file", &code, "--api-key-file", &key]);
        options.into_iter().map(str::to_owned).collect()
    }

    /// Installs into a volume, or repairs, without questions.
    pub fn install(&self, code: &str, key: &str, more: &[&str]) -> Output {
        let mut installer = self.installer();
        installer.arg("install.sh").args(self.options(code, key));
        run(installer.args(more), "")
    }

    /// The installed command, without the certificate in its environment.
    pub fn data2dash(&self, arguments: &[&str], stdin: &str) -> Output {
        let mut command = self.command(self.folder.join("bin/data2dash"));
        run(command.args(arguments), stdin)
    }

    pub fn container_id(&self) -> String {
        docker(&[
            "container",
            "inspect",
            "--format",
            "{{.Id}} {{.State.Status}}",
            &self.name,
        ])
    }

    pub fn is_configured(&self) -> bool {
        self.folder.join("config/runner.env").exists()
    }

    pub fn wait_until_online(&self) {
        let runner = self.platform.runner_id(0);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.server.state.runners.get(runner).is_none() {
            assert!(Instant::now() < deadline, "the runner is not online");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let filter = format!("name={}", self.name);
        for (list, remove) in [
            (["ps", "--all"], &["rm", "--force", "--volumes"][..]),
            (["volume", "ls"], &["volume", "rm"]),
        ] {
            let mut command = Command::new("docker");
            let names = run(
                command.args(list).args(["--quiet", "--filter", &filter]),
                "",
            );
            for name in String::from_utf8_lossy(&names.stdout).lines() {
                run(Command::new("docker").args(remove).arg(name), "");
            }
        }
        run(Command::new("docker").args(["rmi", &self.image]), "");
    }
}
