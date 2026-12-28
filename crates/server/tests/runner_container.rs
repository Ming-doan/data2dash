//! A runner in a container whose firewall drops every incoming connection. It needs Docker.

mod runner_support;
mod support;

use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use data2dash_runner::{
    client::Client,
    connect::{Network, ProxySettings, ServerAddress, Trust},
};
use data2dash_server::features::runners::RunnerIdentity;
use runner_support::{
    client, double, doubling, identity, known, net::Authority, run, start, test_runners,
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

const TOOLS: &str = "FROM alpine:3.23\nRUN apk add --no-cache iptables\n";
const PORT: u16 = 9000;

fn docker(arguments: &[&str]) -> String {
    let output = Command::new("docker").args(arguments).output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "docker {arguments:?}: {error}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Everything that the test creates. The names are unique, so nothing else is touched.
struct Sandbox {
    name: String,
    /// Where the server puts its certificate authority for the runner.
    trust: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let name = format!("data2dash-test-{}", Uuid::now_v7());
        docker(&["network", "create", &name]);
        let trust = Path::new(env!("CARGO_TARGET_TMPDIR")).join(&name);
        std::fs::create_dir_all(&trust).unwrap();
        Self { name, trust }
    }

    fn server(&self) -> String {
        format!("{}-server", self.name)
    }

    fn runner(&self) -> String {
        format!("{}-runner", self.name)
    }

    /// Runs one of the functions below in a container.
    fn start(&self, container: &str, network: &str, function: &str, identity: RunnerIdentity) {
        let program = std::env::current_exe().unwrap();
        let mut arguments = vec!["run", "--detach", "--name", container, "--network", network];
        if function == SERVER_NAME {
            arguments.extend(["--network-alias", "server.test"]);
        }
        let options = [
            format!("--volume={}:/program:ro", program.display()),
            format!("--volume={}:/trust", self.trust.display()),
            format!("--env=SSL_CERT_FILE={AUTHORITY_FILE}"),
            format!("--env=TEST_RUNNER_ID={}", identity.runner_id),
            format!("--env=TEST_ACCOUNT_ID={}", identity.account_id),
        ];
        arguments.extend(options.iter().map(String::as_str));
        arguments.extend(["debian:trixie-slim", "/program", "--ignored", "--exact"]);
        arguments.extend([function, "--nocapture"]);
        docker(&arguments);
    }

    /// Runs a command in the network of the sandbox, where it may change the firewall.
    fn firewall(&self, command: &str) {
        let network = format!("container:{}", self.name);
        docker(&[
            "run",
            "--rm",
            "--network",
            &network,
            "--cap-add",
            "NET_ADMIN",
            "data2dash-test-tools",
            "sh",
            "-c",
            command,
        ]);
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let remove = |arguments: &[&str]| {
            let command = &mut Command::new("docker");
            let _ = command.args(arguments).output();
        };
        remove(&["rm", "--force", &self.runner(), &self.server(), &self.name]);
        remove(&["network", "rm", &self.name]);
        let _ = std::fs::remove_dir_all(&self.trust);
    }
}

fn build_tools() {
    let mut build = Command::new("docker")
        .args(["build", "--quiet", "--tag", "data2dash-test-tools", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut build.stdin.take().unwrap(), TOOLS.as_bytes()).unwrap();
    assert!(build.wait().unwrap().success());
}

async fn can_enter(address: SocketAddr) -> bool {
    for _ in 0..5 {
        let connecting = timeout(Duration::from_millis(500), TcpStream::connect(address));
        if matches!(connecting.await, Ok(Ok(_))) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
#[ignore = "needs Docker"]
async fn a_runner_works_where_every_incoming_connection_is_blocked() {
    build_tools();
    let sandbox = Sandbox::new();
    let listen = format!("while true; do nc -l -p {PORT} < /dev/null; done");
    docker(&[
        "run",
        "--detach",
        "--name",
        &sandbox.name,
        "--network",
        &sandbox.name,
        "data2dash-test-tools",
        "sh",
        "-c",
        &listen,
    ]);
    let inspect = |format: &str| docker(&["inspect", "--format", format, &sandbox.name]);
    let inside: IpAddr = inspect("{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}")
        .parse()
        .unwrap();

    // The probe proves that the firewall is what blocks.
    let inside = SocketAddr::new(inside, PORT);
    assert!(can_enter(inside).await);
    // Docker answers name lookups on the loopback device.
    sandbox.firewall(
        "iptables -A INPUT -i lo -j ACCEPT && \
         iptables -A INPUT -m conntrack --ctstate ESTABLISHED -j ACCEPT && \
         iptables -P INPUT DROP",
    );
    assert!(!can_enter(inside).await);

    // This test program is also the server and the runner, each in a container of its own. The
    // server is not on the host, because the firewall of the host may block containers.
    let identity = identity();
    sandbox.start(&sandbox.server(), &sandbox.name, SERVER_NAME, identity);
    let network = format!("container:{}", sandbox.name);
    sandbox.start(
        &sandbox.runner(),
        &network,
        "runner_in_the_container",
        identity,
    );

    let answered = timeout(
        Duration::from_secs(30),
        tokio::process::Command::new("docker")
            .args(["wait", &sandbox.server()])
            .output(),
    );
    let answered = answered.await.map(|output| output.unwrap().stdout);
    let logs = docker(&["logs", &sandbox.server()]);
    assert_eq!(answered.as_deref(), Ok(&b"0\n"[..]), "{logs}");
    assert!(!can_enter(inside).await);
}

fn variable<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok()?.parse().ok()
}

fn identity_from_the_test() -> Option<RunnerIdentity> {
    Some(RunnerIdentity {
        runner_id: variable("TEST_RUNNER_ID")?,
        account_id: variable("TEST_ACCOUNT_ID")?,
    })
}

const SERVER_NAME: &str = "server_in_the_container";
const AUTHORITY_FILE: &str = "/trust/ca.pem";

/// Not a test of its own: the test above runs it in a container. It ends well when the runner
/// has answered.
#[tokio::test]
#[ignore = "runs in a container"]
async fn server_in_the_container() {
    let Some(identity) = identity_from_the_test() else {
        return;
    };
    let authority = Authority::new();
    let server = start(test_runners()).await;
    let front = TcpListener::bind("0.0.0.0:443").await.unwrap();
    authority.front("server.test", front, server.address).await;
    std::fs::write("/trust/new.pem", authority.pem()).unwrap();
    std::fs::rename("/trust/new.pem", AUTHORITY_FILE).unwrap();

    known(&server.state, identity.runner_id).await;
    assert_eq!(double(&server.state, identity.runner_id, 5).await, 10);
}

/// Not a test of its own, like the one before.
#[tokio::test]
#[ignore = "runs in a container"]
async fn runner_in_the_container() {
    let Some(identity) = identity_from_the_test() else {
        return;
    };
    while !std::fs::exists(AUTHORITY_FILE).unwrap() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let network = Network {
        proxy: ProxySettings::default(),
        trust: Trust::system().unwrap(),
    };
    let _runner = run(Client {
        server: ServerAddress::parse("https://server.test").unwrap(),
        network,
        ..client("http://localhost", identity, doubling())
    });
    std::future::pending::<()>().await;
}
