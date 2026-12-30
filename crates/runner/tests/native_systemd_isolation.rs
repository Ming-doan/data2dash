//! End-to-end native Linux (.deb / .rpm + systemd) isolation, lifecycle, and migration tests
//! for issue #52 across Debian, Ubuntu, and Fedora throwaway containers.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use data2dash_protocol::{
    CallError, Handlers, Item, Peer,
    files::{FileFormat, ReadOptions},
    identity::{Base64, Challenge, Paired},
    limits::Timing,
    message::{Auth, Message, Welcome, encode},
    runners::RevokeSelf,
    scripts::{RunScript, ScriptErrorCode},
    transport::{CloseReason, Frame, Transport, TransportError},
    worker::{Job, JobRequest, Reply, Source, StreamEnd, StreamHeader, TableFile},
};
use futures_util::{SinkExt, StreamExt};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json, value::to_raw_value};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::{
    accept_async,
    tungstenite::{Error as WsError, Message as WsMessage, protocol::CloseFrame},
};
use uuid::Uuid;

struct BuiltPackages {
    _temp_dir: Option<PathBuf>,
    deb_path: PathBuf,
    rpm_path: PathBuf,
}

static PACKAGES: OnceLock<BuiltPackages> = OnceLock::new();
static CONTAINER_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn container_lock() -> &'static tokio::sync::Mutex<()> {
    CONTAINER_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

fn packages() -> &'static BuiltPackages {
    PACKAGES.get_or_init(|| {
        if let (Ok(deb), Ok(rpm)) = (
            std::env::var("D2D_TEST_DEB_PATH"),
            std::env::var("D2D_TEST_RPM_PATH"),
        ) && !deb.trim().is_empty()
            && !rpm.trim().is_empty()
        {
            let deb_path = PathBuf::from(deb);
            let rpm_path = PathBuf::from(rpm);
            assert!(
                deb_path.is_file(),
                "D2D_TEST_DEB_PATH missing: {deb_path:?}"
            );
            assert!(
                rpm_path.is_file(),
                "D2D_TEST_RPM_PATH missing: {rpm_path:?}"
            );
            return BuiltPackages {
                _temp_dir: None,
                deb_path,
                rpm_path,
            };
        }

        let out_dir = workspace_root().join("target/test-native-packages");
        fs::create_dir_all(&out_dir).unwrap();
        let status = Command::new("docker")
            .args([
                "buildx",
                "build",
                "--file",
                "packaging/linux/Dockerfile.build",
                "--build-arg",
                "CARGO_BUILD_JOBS=2",
                "--build-arg",
                "PKG_VERSION=0.1.0",
                "--output",
            ])
            .arg(format!("type=local,dest={}", out_dir.display()))
            .arg(workspace_root())
            .status()
            .expect("docker buildx build must execute");
        assert!(status.success(), "native package build failed");

        let mut deb_path = None;
        let mut rpm_path = None;
        for entry in fs::read_dir(&out_dir).unwrap() {
            let p = entry.unwrap().path();
            match p.extension().and_then(|s| s.to_str()) {
                Some("deb") => deb_path = Some(p),
                Some("rpm") => rpm_path = Some(p),
                _ => {}
            }
        }
        BuiltPackages {
            _temp_dir: Some(out_dir),
            deb_path: deb_path.expect(".deb output missing"),
            rpm_path: rpm_path.expect(".rpm output missing"),
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Distro {
    DebianTrixie,
    Ubuntu2404,
    Fedora42,
}

impl Distro {
    const ALL: [Self; 3] = [Self::DebianTrixie, Self::Ubuntu2404, Self::Fedora42];

    fn name(self) -> &'static str {
        match self {
            Self::DebianTrixie => "debian-trixie",
            Self::Ubuntu2404 => "ubuntu-24.04",
            Self::Fedora42 => "fedora-42",
        }
    }

    fn base_image(self) -> &'static str {
        match self {
            Self::DebianTrixie => "debian:trixie-slim",
            Self::Ubuntu2404 => "ubuntu:24.04",
            Self::Fedora42 => "fedora:42",
        }
    }

    fn is_rpm(self) -> bool {
        matches!(self, Self::Fedora42)
    }

    fn systemd_dockerfile(self) -> String {
        match self {
            Self::DebianTrixie | Self::Ubuntu2404 => format!(
                "FROM {}
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update -qq && \\
    apt-get install -y -qq --no-install-recommends \\
        systemd systemd-sysv dbus ca-certificates util-linux tar gzip libcap2-bin libstdc++6 procps sudo python3 && \\
    rm -rf /var/lib/apt/lists/*
STOPSIGNAL SIGRTMIN+3
CMD [\"/bin/sh\", \"-ec\", \"mount -o remount,rw /sys/fs/cgroup && exec /lib/systemd/systemd\"]
",
                self.base_image()
            ),
            Self::Fedora42 => "FROM fedora:42
RUN dnf install -y -q systemd util-linux ca-certificates tar gzip libcap libstdc++ procps-ng sudo python3 rpm-build && \\
    dnf clean all
STOPSIGNAL SIGRTMIN+3
CMD [\"/bin/sh\", \"-ec\", \"mount -o remount,rw /sys/fs/cgroup && exec /usr/lib/systemd/systemd\"]
"
            .to_owned(),
        }
    }
}

struct SystemdImageGuard {
    tag: String,
}

impl SystemdImageGuard {
    fn build(distro: Distro) -> Self {
        let tag = format!("d2d-52-sys-{}:{}", distro.name(), Uuid::now_v7().simple());
        let ctx = std::env::temp_dir().join(format!("d2d-52-ctx-{}", Uuid::now_v7().simple()));
        fs::create_dir_all(&ctx).unwrap();
        fs::write(ctx.join("Dockerfile"), distro.systemd_dockerfile()).unwrap();
        let status = Command::new("docker")
            .args(["build", "--memory", "1g", "-t", &tag])
            .arg(&ctx)
            .status()
            .expect("docker build systemd test image");
        let _ = fs::remove_dir_all(&ctx);
        assert!(
            status.success(),
            "failed to build systemd image for {}",
            distro.name()
        );
        Self { tag }
    }
}

impl Drop for SystemdImageGuard {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rmi", "-f", &self.tag])
            .output();
    }
}

struct SystemdContainer {
    name: String,
    pkg_mount_dir: PathBuf,
}

impl SystemdContainer {
    fn start(image_tag: &str, distro: Distro, use_host_net: bool) -> Self {
        Self::start_inner(image_tag, distro, use_host_net, false)
    }

    fn start_no_unshare(image_tag: &str, distro: Distro) -> Self {
        Self::start_inner(image_tag, distro, false, true)
    }

    fn start_inner(
        image_tag: &str,
        distro: Distro,
        use_host_net: bool,
        deny_unshare: bool,
    ) -> Self {
        let pkgs = packages();
        let pkg_mount_dir =
            std::env::temp_dir().join(format!("d2d-52-pkgmnt-{}", Uuid::now_v7().simple()));
        fs::create_dir_all(&pkg_mount_dir).unwrap();
        fs::copy(
            &pkgs.deb_path,
            pkg_mount_dir.join(pkgs.deb_path.file_name().unwrap()),
        )
        .unwrap();
        fs::copy(
            &pkgs.rpm_path,
            pkg_mount_dir.join(pkgs.rpm_path.file_name().unwrap()),
        )
        .unwrap();
        let seccomp_path = pkg_mount_dir.join("no-unshare.json");
        if deny_unshare {
            fs::write(
                &seccomp_path,
                r#"{"defaultAction":"SCMP_ACT_ALLOW","syscalls":[{"names":["unshare"],"action":"SCMP_ACT_ERRNO","errnoRet":1}]}"#,
            )
            .unwrap();
        }

        let name = format!("d2d-52-{}-{}", distro.name(), Uuid::now_v7().simple());
        let mut cmd = Command::new("docker");
        cmd.args([
            "run",
            "-d",
            "--rm",
            "--name",
            &name,
            "--memory",
            "1g",
            "--memory-swap",
            "1g",
            "--cap-add=SYS_ADMIN",
            "--cap-add=SYS_PTRACE",
            "--security-opt",
            "apparmor=unconfined",
            "--cgroupns=private",
            "--tmpfs",
            "/tmp",
            "--tmpfs",
            "/run",
            "--tmpfs",
            "/run/lock",
            "-v",
            &format!("{}:/pkgs:ro", pkg_mount_dir.display()),
        ]);
        if deny_unshare {
            cmd.args([
                "--security-opt",
                &format!("seccomp={}", seccomp_path.display()),
            ]);
        }
        if use_host_net {
            cmd.args(["--network", "host"]);
        }
        cmd.arg(image_tag);
        let out = cmd.output().expect("docker run systemd container");
        assert!(
            out.status.success(),
            "docker run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let container = Self {
            name,
            pkg_mount_dir,
        };
        container.wait_for_systemd();
        container
    }

    fn wait_for_systemd(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let out = self.exec("systemctl is-system-running 2>/dev/null || true");
            let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if state == "running" || state == "degraded" {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        panic!("systemd inside {} did not boot in time", self.name);
    }

    fn exec(&self, cmd: &str) -> Output {
        Command::new("docker")
            .args(["exec", &self.name, "/bin/sh", "-c", cmd])
            .output()
            .expect("docker exec")
    }

    fn exec_ok(&self, cmd: &str) -> String {
        let out = self.exec(cmd);
        assert!(
            out.status.success(),
            "command failed inside {}: {}\nstdout={}\nstderr={}",
            self.name,
            cmd,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn install_package(&self, distro: Distro) {
        if distro.is_rpm() {
            self.exec_ok("rpm -ivh /pkgs/data2dash-runner-*-1.*.rpm");
        } else {
            self.exec_ok("dpkg -i /pkgs/data2dash-runner_*-1_*.deb");
        }
        if let Ok(cli_path) = std::env::var("D2D_TEST_CLI_PATH") {
            let status = Command::new("docker")
                .args([
                    "cp",
                    &cli_path,
                    &format!("{}:/usr/bin/data2dash", self.name),
                ])
                .status()
                .expect("docker cp D2D_TEST_CLI_PATH");
            assert!(status.success(), "docker cp D2D_TEST_CLI_PATH failed");
            self.exec_ok("chown root:root /usr/bin/data2dash && chmod 0755 /usr/bin/data2dash");
        }
        if let Ok(exec_path) = std::env::var("D2D_TEST_EXEC_PATH") {
            let status = Command::new("docker")
                .args([
                    "cp",
                    &exec_path,
                    &format!("{}:/usr/libexec/data2dash/data2dash-exec", self.name),
                ])
                .status()
                .expect("docker cp D2D_TEST_EXEC_PATH");
            assert!(status.success(), "docker cp D2D_TEST_EXEC_PATH failed");
            self.exec_ok(
                "chown root:data2dash /usr/libexec/data2dash/data2dash-exec && chmod 0750 /usr/libexec/data2dash/data2dash-exec && setcap cap_chown,cap_setgid,cap_setuid,cap_kill=ep /usr/libexec/data2dash/data2dash-exec",
            );
        }
        if let Ok(migrate_path) = std::env::var("D2D_TEST_MIGRATE_PATH") {
            let status = Command::new("docker")
                .args([
                    "cp",
                    &migrate_path,
                    &format!(
                        "{}:/usr/libexec/data2dash/migrate-from-docker.sh",
                        self.name
                    ),
                ])
                .status()
                .expect("docker cp D2D_TEST_MIGRATE_PATH");
            assert!(status.success(), "docker cp D2D_TEST_MIGRATE_PATH failed");
            self.exec_ok("chown root:root /usr/libexec/data2dash/migrate-from-docker.sh && chmod 0755 /usr/libexec/data2dash/migrate-from-docker.sh");
        }
        if let Ok(service_path) = std::env::var("D2D_TEST_SERVICE_PATH") {
            let status = Command::new("docker")
                .args([
                    "cp",
                    &service_path,
                    &format!(
                        "{}:/usr/lib/systemd/system/data2dash-runner.service",
                        self.name
                    ),
                ])
                .status()
                .expect("docker cp D2D_TEST_SERVICE_PATH");
            assert!(status.success(), "docker cp D2D_TEST_SERVICE_PATH failed");
            self.exec_ok("chown root:root /usr/lib/systemd/system/data2dash-runner.service && chmod 0644 /usr/lib/systemd/system/data2dash-runner.service && systemctl daemon-reload");
        }
        if let Ok(runner_path) = std::env::var("D2D_TEST_RUNNER_PATH") {
            let status = Command::new("docker")
                .args([
                    "cp",
                    &runner_path,
                    &format!("{}:/usr/libexec/data2dash/data2dash-runner", self.name),
                ])
                .status()
                .expect("docker cp D2D_TEST_RUNNER_PATH");
            assert!(status.success(), "docker cp D2D_TEST_RUNNER_PATH failed");
            self.exec_ok("chown root:data2dash /usr/libexec/data2dash/data2dash-runner && chmod 0750 /usr/libexec/data2dash/data2dash-runner");
        }
    }

    fn run_as_d2d(&self, cmd: &str) -> Output {
        let quoted = cmd.replace('\'', "'\"'\"'");
        self.exec(&format!("runuser -u data2dash -- /bin/sh -c '{quoted}'"))
    }

    fn run_as_role(
        &self,
        uid: u32,
        gid: u32,
        umask: u32,
        cwd: &str,
        script: &str,
        fs_lock: Option<Value>,
    ) -> Output {
        let mut spec = json!({
            "uid": uid,
            "gid": gid,
            "umask": umask,
            "program": "/bin/sh",
            "args": ["-c", script],
            "cwd": cwd,
            "env": [
                ["HOME", cwd],
                ["TMPDIR", cwd],
                ["PATH", "/usr/local/bin:/usr/bin:/bin"]
            ],
            "cpu_seconds": 15,
            "memory_bytes": null,
            "max_processes": 32,
            "max_open_files": 256,
            "max_file_bytes": null
        });
        if let Some(lock) = fs_lock {
            spec["fs_lock"] = lock;
        }
        let spec_str = spec.to_string();
        Command::new("docker")
            .args([
                "exec",
                "-e",
                &format!("D2D_EXEC_SPEC={spec_str}"),
                &self.name,
                "runuser",
                "-u",
                "data2dash",
                "-w",
                "D2D_EXEC_SPEC",
                "--",
                "/usr/libexec/data2dash/data2dash-exec",
                "run",
            ])
            .output()
            .expect("docker exec data2dash-exec")
    }

    fn configure_and_start_service(&self, server_url: &str, pairing_code: Option<&str>) {
        let mut env_body = format!(
            "D2D_SERVER_URL={server_url}\n\
             D2D_DATA_DIR=/var/lib/data2dash\n\
             D2D_HEALTH_SOCKET=/run/data2dash/health.sock\n\
             D2D_EXEC_HELPER=/usr/libexec/data2dash/data2dash-exec\n\
             D2D_DENO_BIN=/usr/libexec/data2dash/deno\n\
             D2D_SANDBOX_DIR=/usr/share/data2dash/sandbox\n\
             D2D_LOG=trace\n"
        );
        if let Some(code) = pairing_code {
            env_body.push_str(&format!("D2D_PAIRING_CODE={code}\n"));
        }
        let script = format!(
            "set -eu
             mkdir -p /etc/data2dash /etc/systemd/system/data2dash-runner.service.d
             chown root:data2dash /etc/data2dash
             chmod 0750 /etc/data2dash
             cat <<'ENV' >/etc/data2dash/runner.env
{env_body}ENV
             chown root:data2dash /etc/data2dash/runner.env
             chmod 0640 /etc/data2dash/runner.env
             cat <<'DROP' >/etc/systemd/system/data2dash-runner.service.d/resources.conf
[Service]
MemoryMax=1G
CPUQuota=200%
DROP
             systemctl daemon-reload
             systemctl enable data2dash-runner.service >/dev/null
             systemctl restart data2dash-runner.service"
        );
        self.exec_ok(&script);
        self.wait_for_init();
    }

    fn wait_for_init(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let out = self.exec(
                "test -f /var/lib/data2dash/identity.json && \
                 test -f /var/lib/data2dash/secrets/secrets.key && \
                 test -f /var/lib/data2dash/secrets/secrets.db && \
                 test -f /var/lib/data2dash/state/projects.db && \
                 test -S /run/data2dash/health.sock",
            );
            if out.status.success() {
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        let logs = self.exec("journalctl -u data2dash-runner.service --no-pager -n 40");
        panic!(
            "service inside {} did not initialize in time:\n{}",
            self.name,
            String::from_utf8_lossy(&logs.stdout)
        );
    }
}

impl Drop for SystemdContainer {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.name])
            .output();
        let _ = fs::remove_dir_all(&self.pkg_mount_dir);
    }
}

fn ws_to_transport<S>(ws: tokio_tungstenite::WebSocketStream<S>) -> Transport
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sink, stream) = ws.split();
    let mapped_sink = sink
        .sink_map_err(|err| match err {
            WsError::Capacity(_) => TransportError::TooLarge,
            WsError::Protocol(_) | WsError::Utf8(_) => TransportError::Invalid,
            _ => TransportError::Lost,
        })
        .with(|frame: Frame| {
            std::future::ready(Ok(match frame {
                Frame::Text(text) => WsMessage::text(text),
                Frame::Binary(data) => WsMessage::Binary(data),
                Frame::Ping => WsMessage::Ping(Default::default()),
                Frame::Pong => WsMessage::Pong(Default::default()),
                Frame::Close(reason) => WsMessage::Close(Some(CloseFrame {
                    code: reason.code.into(),
                    reason: reason.text.into(),
                })),
            }))
        });
    let mapped_stream = stream.filter_map(|msg| {
        std::future::ready(match msg {
            Ok(WsMessage::Text(text)) => Some(Ok(Frame::Text(text.as_str().to_owned()))),
            Ok(WsMessage::Binary(data)) => Some(Ok(Frame::Binary(data))),
            Ok(WsMessage::Ping(_)) => Some(Ok(Frame::Ping)),
            Ok(WsMessage::Pong(_)) => Some(Ok(Frame::Pong)),
            Ok(WsMessage::Close(reason)) => Some(Ok(Frame::Close(match reason {
                Some(f) => CloseReason::new(f.code.into(), f.reason.as_str()),
                None => CloseReason::new(CloseReason::NO_CODE, ""),
            }))),
            Ok(WsMessage::Frame(_)) => None,
            Err(_) => Some(Err(TransportError::Lost)),
        })
    });
    Transport::new(mapped_sink, mapped_stream)
}

async fn bind_port() -> TcpListener {
    for port in 20510u16..=20549 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
            return l;
        }
    }
    TcpListener::bind(("127.0.0.1", 0)).await.unwrap()
}

async fn accept_runner_peer(
    listener: TcpListener,
    expect_pair: bool,
) -> (
    Peer,
    tokio::task::JoinHandle<data2dash_protocol::peer::Ended>,
) {
    let port = listener.local_addr().unwrap().port();
    let (tcp, _) = listener.accept().await.unwrap();
    drop(listener);
    let mut ws = accept_async(tcp).await.unwrap();

    while let Some(Ok(msg)) = ws.next().await {
        if let WsMessage::Text(txt) = msg
            && matches!(Message::decode(&txt), Ok(Some(Message::Hello(_))))
        {
            break;
        }
    }
    let challenge = Auth {
        data: to_raw_value(&Challenge {
            platform: format!("http://127.0.0.1:{port}"),
            nonce: Base64([9u8; 32]),
        })
        .unwrap(),
    };
    ws.send(WsMessage::Text(encode(&challenge).into()))
        .await
        .unwrap();
    while let Some(Ok(msg)) = ws.next().await {
        if let WsMessage::Text(txt) = msg
            && matches!(Message::decode(&txt), Ok(Some(Message::Auth(_))))
        {
            break;
        }
    }
    if expect_pair {
        let paired = Auth {
            data: to_raw_value(&Paired {
                runner_id: Uuid::now_v7(),
            })
            .unwrap(),
        };
        ws.send(WsMessage::Text(encode(&paired).into()))
            .await
            .unwrap();
    }
    ws.send(WsMessage::Text(encode(&Welcome { version: 1 }).into()))
        .await
        .unwrap();

    let transport = ws_to_transport(ws);
    let (peer, connection) = Peer::new(transport, 1, Arc::new(Handlers::new()), Timing::default());
    let conn_task = tokio::spawn(connection.run());
    (peer, conn_task)
}

fn worker_output_native(
    c: &SystemdContainer,
    sandbox_uid: u32,
    gid: u32,
    work: &str,
    job: Job,
) -> Vec<u8> {
    let request = JobRequest {
        work: work.into(),
        memory_bytes: 256 * 1024 * 1024,
        job,
    };
    let request = serde_json::to_string(&request).unwrap();
    let spec = json!({
        "uid": sandbox_uid,
        "gid": gid,
        "umask": 0o027,
        "program": "/usr/libexec/data2dash/data2dash-worker",
        "args": [],
        "cwd": work,
        "env": [],
        "cpu_seconds": 60,
        "memory_bytes": 4_u64 << 30,
        "max_processes": 4096,
        "max_open_files": 512,
        "max_file_bytes": 1_u64 << 30,
    });
    let out = c.run_as_d2d(&format!(
        "D2D_EXEC_SPEC='{spec}' /usr/libexec/data2dash/data2dash-exec run <<'JOB'\n{request}\nJOB"
    ));
    assert!(
        out.status.success(),
        "worker failed: {}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn run_worker_native(
    c: &SystemdContainer,
    sandbox_uid: u32,
    gid: u32,
    work: &str,
    job: Job,
) -> Reply {
    serde_json::from_slice(&worker_output_native(c, sandbox_uid, gid, work, job)).unwrap()
}

fn run_stream_native(
    c: &SystemdContainer,
    sandbox_uid: u32,
    gid: u32,
    work: &str,
    job: Job,
) -> Result<Vec<Value>, StreamEnd> {
    let output = worker_output_native(c, sandbox_uid, gid, work, job);
    let mut rows = Vec::new();
    let mut lines = std::str::from_utf8(&output).unwrap().lines();
    let first = lines.next().expect("a line of the stream");
    if let Ok(end) = serde_json::from_str::<StreamEnd>(first) {
        return Err(end);
    }
    serde_json::from_str::<StreamHeader>(first).expect("a header of the stream");
    for line in lines {
        if line.starts_with('[') {
            rows.push(serde_json::from_str(line).unwrap());
            continue;
        }
        return match serde_json::from_str(line).unwrap() {
            StreamEnd::Ok {} => Ok(rows),
            end => Err(end),
        };
    }
    panic!("missing stream end line")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn native_systemd_isolation_across_debian_ubuntu_and_fedora() {
    let _serial = container_lock().lock().await;
    // Also verify the glibc 2.35 package installs and runs cleanly on Debian 12 (bookworm).
    {
        let pkgs = packages();
        let deb_name = pkgs
            .deb_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let out = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--memory",
                "1g",
                "--memory-swap",
                "1g",
                "-v",
                &format!("{}:/pkgs:ro", pkgs.deb_path.parent().unwrap().display()),
                "debian:bookworm-slim",
                "sh",
                "-ec",
                &format!(
                    "export DEBIAN_FRONTEND=noninteractive
                     apt-get update -qq
                     apt-get install -y -qq --no-install-recommends systemd util-linux ca-certificates tar gzip libcap2-bin libstdc++6 >/dev/null
                     dpkg -i /pkgs/{deb_name}
                     /usr/bin/data2dash --help >/dev/null
                     /usr/libexec/data2dash/data2dash-runner wizard --help >/dev/null
                     /usr/libexec/data2dash/deno --version >/dev/null"
                ),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "debian bookworm compatibility failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    for distro in Distro::ALL {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start(&img.tag, distro, true);

        // Pre-seed conflicting host users (`agent`, `sandbox`, uid 10001) and group GID 65536
        // before installing the package to verify dynamic UIDs + GID collision skipping.
        c.exec_ok(
            "groupadd -g 10001 d2d_conflict && useradd -u 10001 -g 10001 -M -s /usr/sbin/nologin d2d_conflict
             groupadd -g 10002 agent && useradd -u 10002 -g 10002 -M -s /usr/sbin/nologin agent
             groupadd -g 10003 sandbox && useradd -u 10003 -g 10003 -M -s /usr/sbin/nologin sandbox
             groupadd -g 65536 host_corp_group",
        );

        c.install_package(distro);
        c.exec_ok("systemd-analyze verify /usr/lib/systemd/system/data2dash-runner.service");

        // Verify no AI vendor binaries and no SUID/SGID binaries were installed.
        c.exec_ok(
            "set -eu
             for bin in claude codex agy; do
               ! command -v \"$bin\" >/dev/null 2>&1
             done
             test -z \"$(find /usr/libexec/data2dash /usr/share/data2dash /usr/bin/data2dash -perm /6000 2>/dev/null)\"
             test \"$(stat -c '%a' /usr/libexec/data2dash/deno)\" = '711'
             test \"$(stat -c '%u:%g:%a' /usr/share/data2dash/sandbox)\" = '0:0:555'
             test \"$(stat -c '%u:%g:%a' /usr/share/data2dash/sandbox/harness.ts)\" = '0:0:444'
             getcap /usr/libexec/data2dash/data2dash-exec | grep -q cap_setuid",
        );

        let listener = bind_port().await;
        let port = listener.local_addr().unwrap().port();
        let peer_task = tokio::spawn(accept_runner_peer(listener, true));

        c.configure_and_start_service(&format!("http://127.0.0.1:{port}"), Some("7Q2M-0XKD-93TB"));
        let (peer, conn_task) = tokio::time::timeout(Duration::from_secs(20), peer_task)
            .await
            .expect("runner connected")
            .unwrap();

        // Wait for health online.
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let h = c.run_as_d2d("D2D_HEALTH_SOCKET=/run/data2dash/health.sock /usr/libexec/data2dash/data2dash-runner health");
            if h.status.success()
                && String::from_utf8_lossy(&h.stdout).contains(r#""state":"online""#)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "health never online on {}",
                distro.name()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        // Verify systemd process properties, isolated /tmp, and host /tmp untouched.
        let props = c.exec_ok(
            "set -eu
             main_pid=$(systemctl show -p MainPID --value data2dash-runner.service)
             d2d_uid=$(id -u data2dash)
             grep -q \"^Uid:\t${d2d_uid}\t\" /proc/$main_pid/status
             grep -q '^CapEff:\t0000000000000000' /proc/$main_pid/status
             grep -q '^CapBnd:\t00000000000000e1' /proc/$main_pid/status
             grep -q '^NoNewPrivs:\t0' /proc/$main_pid/status
             test \"$(stat -c '%a' /tmp)\" = '1777'
             test \"$(stat -c '%a' /var/tmp)\" = '1777'
             nsenter -t $main_pid -m sh -c 'test \"$(stat -c \"%u:%g:%a\" /tmp)\" = \"0:$(id -g data2dash-agent):1770\"'
             systemctl show -p MemoryMax --value data2dash-runner.service | grep -qx '1073741824'
             systemctl show -p TasksMax --value data2dash-runner.service | grep -qx '4096'",
        );
        let _ = props;

        // Resolve dynamic UIDs inside container.
        let d2d_uid: u32 = c.exec_ok("id -u data2dash").trim().parse().unwrap();
        let agent_uid: u32 = c.exec_ok("id -u data2dash-agent").trim().parse().unwrap();
        let sandbox_uid: u32 = c.exec_ok("id -u data2dash-sandbox").trim().parse().unwrap();
        let script0_uid: u32 = c
            .exec_ok("id -u data2dash-script-0")
            .trim()
            .parse()
            .unwrap();
        let script1_uid: u32 = c
            .exec_ok("id -u data2dash-script-1")
            .trim()
            .parse()
            .unwrap();
        assert_ne!(agent_uid, 10002);
        assert_ne!(sandbox_uid, 10003);

        // Verify prepare-project rejects colliding GID 65536 and works for 65537 and 65538.
        let proj_a = Uuid::now_v7().to_string();
        let proj_b = Uuid::now_v7().to_string();
        let collide = c.run_as_d2d(&format!(
            "/usr/libexec/data2dash/data2dash-exec prepare-project /var/lib/data2dash {proj_a} 65536"
        ));
        assert!(
            !collide.status.success(),
            "prepare-project accepted colliding GID 65536"
        );

        let setup_out = c.run_as_d2d(&format!(
            "set -eu
             /usr/libexec/data2dash/data2dash-exec prepare-project /var/lib/data2dash {proj_a} 65537
             /usr/libexec/data2dash/data2dash-exec prepare-project /var/lib/data2dash {proj_b} 65538
             printf 'project-a-data' > /var/lib/data2dash/projects/{proj_a}/data/marker.txt
             chmod 0640 /var/lib/data2dash/projects/{proj_a}/data/marker.txt
             printf 'project-b-data' > /var/lib/data2dash/projects/{proj_b}/data/marker.txt
             chmod 0640 /var/lib/data2dash/projects/{proj_b}/data/marker.txt"
        ));
        assert!(
            setup_out.status.success(),
            "{}",
            String::from_utf8_lossy(&setup_out.stderr)
        );

        c.exec_ok(&format!(
            "printf '{{\"version\":3,\"sources\":[\"secret-leak.ts\"],\"names\":[],\"mappings\":\"AAAA\"}}' > /var/lib/data2dash/probe-map.json && chmod 0644 /var/lib/data2dash/probe-map.json && chown {d2d_uid}:{d2d_uid} /var/lib/data2dash/probe-map.json"
        ));

        // 1. Agent isolation (including /etc/data2dash/runner.env).
        let agent_out = c.run_as_role(
            agent_uid,
            agent_uid,
            0o077,
            "/var/lib/data2dash/agent/empty",
            &format!(
                "set -eu
                 id -u | grep -qx {agent_uid}
                 grep -q 'NoNewPrivs:\t1' /proc/self/status
                 grep -q 'CapEff:\t0000000000000000' /proc/self/status
                 for p in \
                   /var/lib/data2dash/identity.json \
                   /var/lib/data2dash/runner.json \
                   /var/lib/data2dash/secrets/secrets.key \
                   /var/lib/data2dash/secrets/secrets.db \
                   /var/lib/data2dash/state/projects.db \
                   /etc/data2dash/runner.env \
                   /var/lib/data2dash/projects/{proj_a}/data/marker.txt; do
                   ! cat \"$p\" >/dev/null 2>&1 && ! test -r \"$p\"
                 done
                 test ! -x /usr/libexec/data2dash/data2dash-exec
                 ! touch /var/lib/data2dash/agent/empty/deny 2>/dev/null"
            ),
            None,
        );
        assert!(
            agent_out.status.success(),
            "{} agent isolation failed: {}",
            distro.name(),
            String::from_utf8_lossy(&agent_out.stderr)
        );

        // 2. Sandbox isolation (Project A vs Project B, secrets, /etc/data2dash/runner.env, /tmp).
        let sa_out = c.run_as_role(
            sandbox_uid,
            65537,
            0o027,
            &format!("/var/lib/data2dash/projects/{proj_a}/work"),
            &format!(
                "set -eu
                 id -u | grep -qx {sandbox_uid}
                 id -g | grep -qx 65537
                 test \"$(cat /var/lib/data2dash/projects/{proj_a}/data/marker.txt)\" = 'project-a-data'
                 echo ok > /var/lib/data2dash/projects/{proj_a}/work/out.txt
                 ! touch /var/lib/data2dash/projects/{proj_a}/data/deny 2>/dev/null
                 for p in \
                   /var/lib/data2dash/projects/{proj_b}/data/marker.txt \
                   /var/lib/data2dash/identity.json \
                   /var/lib/data2dash/secrets/secrets.key \
                   /etc/data2dash/runner.env \
                   /var/lib/data2dash/agent/home; do
                   ! test -r \"$p\"
                 done
                 test ! -x /usr/libexec/data2dash/data2dash-exec"
            ),
            None,
        );
        assert!(
            sa_out.status.success(),
            "{} sandbox isolation failed: {}",
            distro.name(),
            String::from_utf8_lossy(&sa_out.stderr)
        );

        // 3. Worker imports CSV and queries Parquet for A while refusing B, secrets, and localhost HTTP.
        let work = format!("/var/lib/data2dash/projects/{proj_a}/work/job");
        let csv_a = format!("/var/lib/data2dash/projects/{proj_a}/data/files/a.csv");
        let csv_b = format!("/var/lib/data2dash/projects/{proj_b}/data/files/a.csv");
        c.run_as_d2d(&format!(
            "set -eu
             mkdir -m 0750 /var/lib/data2dash/projects/{proj_a}/data/files /var/lib/data2dash/projects/{proj_b}/data/files
             printf 'code\\n007\\n' > {csv_a}
             printf 'code\\n999\\n' > {csv_b}
             chmod 0640 {csv_a} {csv_b}
             mkdir -m 0750 {work} && mkdir {work}/out {work}/tmp && chmod 0770 {work}/out {work}/tmp"
        ));
        let imported = run_worker_native(
            &c,
            sandbox_uid,
            65537,
            &work,
            Job::Import {
                source: Source {
                    input: csv_a.clone().into(),
                    format: FileFormat::Csv,
                    name: "a".into(),
                    options: ReadOptions::default(),
                    previous: Vec::new(),
                },
                out: format!("{work}/out").into(),
            },
        );
        let Reply::Imported(tables) = imported else {
            panic!("worker import failed on {}: {imported:?}", distro.name());
        };
        let q = run_stream_native(
            &c,
            sandbox_uid,
            65537,
            &work,
            Job::Query {
                tables: vec![TableFile {
                    name: "a".into(),
                    path: format!("{work}/out/{}", tables[0].file).into(),
                }],
                sql: "SELECT code FROM a".into(),
                params: Vec::new(),
            },
        );
        assert_eq!(q.expect("rows on native worker"), [json!(["007"])]);
        for forbidden_sql in [
            format!("SELECT * FROM read_csv('{csv_b}')"),
            "SELECT * FROM read_text('/var/lib/data2dash/secrets/secrets.key')".into(),
            "SELECT * FROM read_csv('http://127.0.0.1:9/a.csv')".into(),
        ] {
            let r = run_stream_native(
                &c,
                sandbox_uid,
                65537,
                &work,
                Job::Query {
                    tables: vec![],
                    sql: forbidden_sql.clone(),
                    params: Vec::new(),
                },
            );
            assert!(
                matches!(r, Err(StreamEnd::QueryError { .. })),
                "{forbidden_sql}: {r:?}"
            );
        }

        // 4. Script sandbox isolation + Landlock + cross-slot + real WS RunScript + memory bomb.
        let fs_probe = c.run_as_role(
            script0_uid,
            script0_uid,
            0o077,
            "/usr/share/data2dash/sandbox",
            &format!(
                "set -eu
                 if ( : < /etc/passwd ) 2>/dev/null; then
                   echo 'script opened /etc/passwd under Landlock' >&2
                   exit 1
                 fi
                 for p in /usr/libexec/data2dash/deno /var/lib/data2dash/secrets/secrets.key /var/lib/data2dash/projects/{proj_a}/data/marker.txt /etc/data2dash/runner.env; do
                   ! test -r \"$p\"
                 done"
            ),
            None,
        );
        assert!(
            fs_probe.status.success(),
            "{} script fs_probe failed: {}",
            distro.name(),
            String::from_utf8_lossy(&fs_probe.stderr)
        );

        // Cross-slot isolation: script0 cannot signal or read /proc/environ of script1.
        let slot1_spec = json!({
            "uid": script1_uid,
            "gid": script1_uid,
            "umask": 0o077,
            "program": "/bin/sh",
            "args": ["-c", "read -r _hold"],
            "cwd": "/usr/share/data2dash/sandbox",
            "env": [],
            "cpu_seconds": 15,
            "memory_bytes": null,
            "max_processes": 32,
            "max_open_files": 64,
            "max_file_bytes": null
        })
        .to_string();
        let mut slot1_child = Command::new("docker")
            .args([
                "exec",
                "-i",
                "-e",
                &format!("D2D_EXEC_SPEC={slot1_spec}"),
                &c.name,
                "runuser",
                "-u",
                "data2dash",
                "-w",
                "D2D_EXEC_SPEC",
                "--",
                "/usr/libexec/data2dash/data2dash-exec",
                "run",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let _slot1_stdin = slot1_child.stdin.take().unwrap();
        let mut slot1_pid = None;
        for _ in 0..30 {
            let out = c.exec(&format!(
                "for p in /proc/[0-9]*; do if grep -q '^Uid:\t{script1_uid}\t' \"$p/status\" 2>/dev/null; then basename \"$p\"; break; fi; done"
            ));
            if let Ok(pid) = String::from_utf8_lossy(&out.stdout).trim().parse::<u32>() {
                slot1_pid = Some(pid);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let slot1_pid = slot1_pid.expect("slot 1 child running");
        let cross_out = c.run_as_role(
            script0_uid,
            script0_uid,
            0o077,
            "/usr/share/data2dash/sandbox",
            &format!(
                "set -eu
                 ! kill -TERM {slot1_pid} 2>/dev/null
                 ! test -r /proc/{slot1_pid}/environ"
            ),
            None,
        );
        let _ = slot1_child.kill();
        let _ = slot1_child.wait();
        assert!(
            cross_out.status.success(),
            "cross-slot failed on {}",
            distro.name()
        );

        // Real script over live WebSocket + source-map escape attempt + memory bomb + cancel.
        let script_call = peer
            .call(
                RunScript {
                    project_id: Uuid::now_v7(),
                    script_id: None,
                    code: r#"
import { mean } from 'stats';
export default async (ctx) => {
  let escaped = false;
  try {
    const m = await import('data:application/javascript,export%20function%20f()%20%7B%20throw%20new%20Error(%22boom%22);%20%7D%0A//#%20sourceMappingURL=file:///var/lib/data2dash/probe-map.json');
    m.f();
  } catch (e) {
    if (String(e && e.stack || e).includes('secret-leak.ts')) escaped = true;
  }
  ctx.log('info', 'native-ok');
  return [{ score: mean([10, 20]), escaped }];
};
"#
                    .into(),
                    params: serde_json::Map::new(),
                    approved_hosts: vec![],
                },
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        let mut ndjson = Vec::new();
        while let Some(item) = match script_call.next().await {
            Ok(item) => item,
            Err(err) => {
                let logs = c.exec("journalctl -u data2dash-runner.service --no-pager -n 100");
                panic!(
                    "script_call.next failed on {}: {err:?}\njournal:\n{}",
                    distro.name(),
                    String::from_utf8_lossy(&logs.stdout)
                );
            }
        } {
            if let Item::Data(chunk) = item {
                ndjson.extend_from_slice(&chunk);
            }
        }
        let ans = match script_call.answer().await {
            Ok(ans) => ans,
            Err(err) => {
                let logs = c.exec("journalctl -u data2dash-runner.service --no-pager -n 80");
                panic!(
                    "script_call failed on {}: {err:?}\njournal:\n{}",
                    distro.name(),
                    String::from_utf8_lossy(&logs.stdout)
                );
            }
        };
        assert_eq!(ans.row_count, 1);
        assert_eq!(
            serde_json::from_slice::<Value>(ndjson.trim_ascii()).unwrap(),
            json!({ "score": 15, "escaped": false })
        );

        let bomb_call = peer
            .call(
                RunScript {
                    project_id: Uuid::now_v7(),
                    script_id: None,
                    code: "export default () => { const b = []; while (true) { const a = new Uint8Array(16 * 1024 * 1024); a.fill(1); b.push(a); } };".into(),
                    params: serde_json::Map::new(),
                    approved_hosts: vec![],
                },
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        match bomb_call.answer().await.unwrap_err() {
            CallError::Failed(f) => assert_eq!(f.code, ScriptErrorCode::MemoryLimit.as_str()),
            other => panic!("expected MemoryLimit, got {other:?}"),
        }

        let loop_call = peer
            .call(
                RunScript {
                    project_id: Uuid::now_v7(),
                    script_id: None,
                    code: "export default () => { while (true) {} };".into(),
                    params: serde_json::Map::new(),
                    approved_hosts: vec![],
                },
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        drop(loop_call);
        tokio::time::sleep(Duration::from_millis(350)).await;

        c.exec_ok(
            "set -eu
             for u in data2dash-script-0 data2dash-script-1 data2dash-script-2 data2dash-script-3; do
               uid=$(id -u $u)
               for p in /proc/[0-9]*; do
                 ! grep -q \"^Uid:\t${uid}\t\" \"$p/status\" 2>/dev/null
               done
             done",
        );

        // 5. Logs must contain zero secrets.
        let dump = c.exec_ok(
            "cat /var/lib/data2dash/identity.json && printf '\\n---\\n' && base64 -w0 /var/lib/data2dash/secrets/secrets.key",
        );
        let (id_json_str, key_b64) = dump.split_once("\n---\n").unwrap();
        let id_json: Value = serde_json::from_str(id_json_str).unwrap();
        let logs = c.exec_ok("journalctl -u data2dash-runner.service --no-pager");
        for secret in [
            "7Q2M-0XKD-93TB",
            "7Q2M0XKD93TB",
            id_json["signing_key"].as_str().unwrap(),
            id_json["sealing_key"].as_str().unwrap(),
            key_b64.trim(),
        ] {
            assert!(
                !logs.contains(secret),
                "secret leaked in journal on {}",
                distro.name()
            );
        }

        // 6. KillMode=control-group + init-layout symlink resistance.
        let symlink_res = c.run_as_d2d(
            "set -eu
             rm -rf /var/lib/data2dash/agent/home
             ln -s /var/lib/data2dash/secrets/secrets.key /var/lib/data2dash/agent/home
             /usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash
             test -d /var/lib/data2dash/agent/home && test ! -L /var/lib/data2dash/agent/home",
        );
        assert!(
            symlink_res.status.success(),
            "init-layout symlink regression failed"
        );

        peer.close(CloseReason::new(CloseReason::STOPPING, "done"));
        let _ = conn_task.await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn uninstall_upgrade_and_rollback_preserve_data_across_distros() {
    let _serial = container_lock().lock().await;
    for distro in Distro::ALL {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start(&img.tag, distro, true);
        c.install_package(distro);

        let listener = bind_port().await;
        let port = listener.local_addr().unwrap().port();
        let peer_task = tokio::spawn(accept_runner_peer(listener, true));
        c.configure_and_start_service(&format!("http://127.0.0.1:{port}"), Some("7Q2M-0XKD-93TB"));
        let (peer1, conn1) = tokio::time::timeout(Duration::from_secs(20), peer_task)
            .await
            .unwrap()
            .unwrap();

        let fp_before = c.exec_ok(
            "python3 -c 'import json; print(json.load(open(\"/var/lib/data2dash/identity.json\"))[\"fingerprint\"])'",
        );
        let hashes_before = c.exec_ok(
            "sha256sum /var/lib/data2dash/identity.json /var/lib/data2dash/secrets/secrets.key /etc/data2dash/runner.env",
        );
        peer1.close(CloseReason::new(CloseReason::STOPPING, "reconnect test"));
        let _ = conn1.await;

        // Build synthetic v0.2.0 and failing v0.3.0 packages to verify upgrade, rollback, and failed upgrade.
        if distro.is_rpm() {
            c.exec_ok(
                "set -eu
                 mkdir -p /tmp/rpmbuild/SPECS /tmp/rpmbuild/RPMS
                 cat <<'SPEC' >/tmp/rpmbuild/SPECS/v2.spec
Name: data2dash-runner
Version: 0.2.0
Release: 1
Summary: Data2Dash native runner v2
License: Apache-2.0
%description
Test upgrade package
%install
mkdir -p %{buildroot}/usr/bin %{buildroot}/usr/libexec/data2dash %{buildroot}/usr/share/data2dash/sandbox/libs %{buildroot}/usr/lib/systemd/system %{buildroot}/usr/lib/sysusers.d %{buildroot}/usr/lib/tmpfiles.d %{buildroot}/etc/data2dash
cp -a /usr/bin/data2dash %{buildroot}/usr/bin/
cp -a /usr/libexec/data2dash/* %{buildroot}/usr/libexec/data2dash/
cp -a /usr/share/data2dash/sandbox/* %{buildroot}/usr/share/data2dash/sandbox/
cp -a /usr/lib/systemd/system/data2dash-runner.service %{buildroot}/usr/lib/systemd/system/
cp -a /usr/lib/sysusers.d/data2dash-runner.conf %{buildroot}/usr/lib/sysusers.d/
cp -a /usr/lib/tmpfiles.d/data2dash-runner.conf %{buildroot}/usr/lib/tmpfiles.d/
%post
systemd-sysusers /usr/lib/sysusers.d/data2dash-runner.conf
systemd-tmpfiles --create /usr/lib/tmpfiles.d/data2dash-runner.conf
chown root:data2dash /usr/libexec/data2dash/data2dash-runner /usr/libexec/data2dash/data2dash-exec
chmod 0750 /usr/libexec/data2dash/data2dash-runner /usr/libexec/data2dash/data2dash-exec
setcap cap_chown,cap_setgid,cap_setuid,cap_kill=ep /usr/libexec/data2dash/data2dash-exec
chmod 0711 /usr/libexec/data2dash/deno
systemctl daemon-reload >/dev/null 2>&1 || true
%preun
if [ \"${1:-0}\" -eq 0 ]; then
  systemctl stop data2dash-runner.service >/dev/null 2>&1 || true
  systemctl disable data2dash-runner.service >/dev/null 2>&1 || true
fi
%postun
systemctl daemon-reload >/dev/null 2>&1 || true
if [ \"${1:-0}\" -ge 1 ] && [ -f /etc/data2dash/runner.env ]; then
  systemctl try-restart data2dash-runner.service >/dev/null 2>&1 || true
fi
%files
/usr/bin/data2dash
/usr/libexec/data2dash/data2dash-runner
/usr/libexec/data2dash/data2dash-exec
/usr/libexec/data2dash/data2dash-worker
/usr/libexec/data2dash/deno
/usr/share/data2dash/sandbox
/usr/lib/systemd/system/data2dash-runner.service
/usr/lib/sysusers.d/data2dash-runner.conf
/usr/lib/tmpfiles.d/data2dash-runner.conf
%dir /etc/data2dash
SPEC
                 rpmbuild --define '_topdir /tmp/rpmbuild' -bb /tmp/rpmbuild/SPECS/v2.spec >/dev/null
                 rpm -Uvh /tmp/rpmbuild/RPMS/*/data2dash-runner-0.2.0-1.*.rpm
                 rpm -q data2dash-runner | grep -q 0.2.0
                 systemctl is-active data2dash-runner.service
                 # Failed v0.3.0 upgrade (%pre fails) leaves 0.2.0 working.
                 python3 -c 'import pathlib; p=pathlib.Path(\"/tmp/rpmbuild/SPECS/v2.spec\"); s=p.read_text().replace(\"Version: 0.2.0\",\"Version: 0.3.0\",1).replace(\"%install\",\"%pre\"+chr(10)+\"exit 1\"+chr(10)+\"%install\",1); pathlib.Path(\"/tmp/rpmbuild/SPECS/v3.spec\").write_text(s)'
                 rpmbuild --define '_topdir /tmp/rpmbuild' -bb /tmp/rpmbuild/SPECS/v3.spec >/dev/null
                 ! rpm -Uvh /tmp/rpmbuild/RPMS/*/data2dash-runner-0.3.0-1.*.rpm
                 rpm -q data2dash-runner | grep -q 0.2.0
                 systemctl is-active data2dash-runner.service
                 # Rollback to v0.1.0.
                 rpm -Uvh --oldpackage /pkgs/data2dash-runner-0.1.0-1.*.rpm
                 rpm -q data2dash-runner | grep -q 0.1.0
                 systemctl is-active data2dash-runner.service
                 rm -rf /tmp/rpmbuild",
            );
        } else {
            c.exec_ok(
                "set -eu
                 dpkg-deb -R /pkgs/data2dash-runner_0.1.0-1_*.deb /tmp/deb-v2
                 sed -i 's/^Version: 0.1.0-1/Version: 0.2.0-1/' /tmp/deb-v2/DEBIAN/control
                 dpkg-deb -b /tmp/deb-v2 /tmp/v2.deb >/dev/null
                 dpkg -i /tmp/v2.deb
                 dpkg-query -W -f='${Version}' data2dash-runner | grep -qx '0.2.0-1'
                 systemctl is-active data2dash-runner.service
                 # Failed v0.3.0 preinst leaves v0.2.0 working.
                 sed -i 's/^Version: 0.2.0-1/Version: 0.3.0-1/' /tmp/deb-v2/DEBIAN/control
                 printf '#!/bin/sh\nexit 1\n' >/tmp/deb-v2/DEBIAN/preinst
                 chmod 0755 /tmp/deb-v2/DEBIAN/preinst
                 dpkg-deb -b /tmp/deb-v2 /tmp/v3.deb >/dev/null
                 ! dpkg -i /tmp/v3.deb
                 systemctl is-active data2dash-runner.service
                 # Rollback to v0.1.0.
                 dpkg -i /pkgs/data2dash-runner_0.1.0-1_*.deb
                 dpkg-query -W -f='${Version}' data2dash-runner | grep -qx '0.1.0-1'
                 systemctl is-active data2dash-runner.service
                 rm -rf /tmp/deb-v2 /tmp/v2.deb /tmp/v3.deb",
            );
        }

        // Remove package without purge: service stopped, binaries gone, data + runner.env intact.
        if distro.is_rpm() {
            c.exec_ok("dnf remove -y -q data2dash-runner");
        } else {
            c.exec_ok("apt-get remove -y -qq data2dash-runner");
        }
        let hashes_after_remove = c.exec_ok(
            "set -eu
             test ! -e /usr/libexec/data2dash/data2dash-runner
             test ! -e /usr/bin/data2dash
             sha256sum /var/lib/data2dash/identity.json /var/lib/data2dash/secrets/secrets.key /etc/data2dash/runner.env",
        );
        assert_eq!(hashes_after_remove, hashes_before);

        // Reinstall package and verify it reconnects with identical fingerprint without re-pairing.
        let listener2 = bind_port().await;
        let port2 = listener2.local_addr().unwrap().port();
        c.exec_ok(&format!(
            "sed -i 's|^D2D_SERVER_URL=.*|D2D_SERVER_URL=http://127.0.0.1:{port2}|' /etc/data2dash/runner.env"
        ));
        let peer_task2 = tokio::spawn(accept_runner_peer(listener2, false));
        c.install_package(distro);
        c.exec_ok("systemctl start data2dash-runner.service");
        let (peer2, conn2) = tokio::time::timeout(Duration::from_secs(20), peer_task2)
            .await
            .expect("reinstalled runner reconnected")
            .unwrap();
        let fp_after = c.exec_ok(
            "python3 -c 'import json; print(json.load(open(\"/var/lib/data2dash/identity.json\"))[\"fingerprint\"])'",
        );
        assert_eq!(fp_after, fp_before);

        // On Debian/Ubuntu, test `dpkg --purge` keeps /var/lib/data2dash while removing runner.env.
        if !distro.is_rpm() {
            c.exec_ok(
                "set -eu
                 systemctl stop data2dash-runner.service
                 dpkg --purge data2dash-runner
                 test ! -e /etc/data2dash/runner.env
                 test -f /var/lib/data2dash/identity.json",
            );
            c.install_package(distro);
            c.configure_and_start_service(&format!("http://127.0.0.1:{port2}"), None);
        }

        // `data2dash stop --prune` refuses wrong name, and deletes runner files on `--yes`.
        c.exec_ok(
            "set -eu
             if printf 'wrong-name\\n' | data2dash stop --prune >/dev/null 2>&1; then
               echo 'prune accepted wrong name' >&2
               exit 1
             fi
             test -f /var/lib/data2dash/identity.json
             data2dash stop --prune --yes
             test ! -e /var/lib/data2dash/identity.json
             test ! -e /var/lib/data2dash/secrets/secrets.key
             test ! -e /etc/data2dash/runner.env",
        );

        peer2.close(CloseReason::new(CloseReason::STOPPING, "done"));
        let _ = conn2.await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn cross_user_pty_login_and_proxy_cmdline_safety() {
    let _serial = container_lock().lock().await;
    let img = SystemdImageGuard::build(Distro::DebianTrixie);
    let c = SystemdContainer::start(&img.tag, Distro::DebianTrixie, false);

    // Pre-create shadowed /usr/local/bin/data2dash to verify postinst shadow notice.
    c.exec_ok("printf '#!/bin/sh\n# data2dash: controls the Data2Dash runner\n' >/usr/local/bin/data2dash && chmod 0755 /usr/local/bin/data2dash");
    let install_out = c.exec("dpkg -i /pkgs/data2dash-runner_*-1_*.deb");
    assert!(install_out.status.success());
    let stderr = String::from_utf8_lossy(&install_out.stderr);
    assert!(
        stderr.contains("/usr/local/bin/data2dash"),
        "missing shadow notice: {stderr}"
    );

    // Initialize layout + mock claude binary + runner.env with credentialed HTTPS_PROXY.
    c.exec_ok(
        "set -eu
         mkdir -p /etc/data2dash
         chown root:data2dash /etc/data2dash && chmod 0750 /etc/data2dash
         cat >/etc/data2dash/runner.env <<'ENV'
D2D_SERVER_URL=http://127.0.0.1:9
D2D_DATA_DIR=/var/lib/data2dash
D2D_HEALTH_SOCKET=/run/data2dash/health.sock
D2D_EXEC_HELPER=/usr/libexec/data2dash/data2dash-exec
D2D_DENO_BIN=/usr/libexec/data2dash/deno
D2D_SANDBOX_DIR=/usr/share/data2dash/sandbox
HTTPS_PROXY=http://proxyuser:secret-proxy-pass@127.0.0.1:9
ENV
         chown root:data2dash /etc/data2dash/runner.env && chmod 0640 /etc/data2dash/runner.env
         runuser -u data2dash -- /usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash
         agent_uid=$(id -u data2dash-agent)
         agent_gid=$(id -g data2dash-agent)
         cat >/var/lib/data2dash/agent/bin/claude <<'CLAUDE'
#!/bin/sh
set -eu
if [ \"${1:-}\" = auth ] && [ \"${2:-}\" = status ]; then
  echo '{\"loggedIn\":true,\"authMethod\":\"claude.ai\"}'
  exit 0
fi
if [ \"${1:-}\" = auth ] && [ \"${2:-}\" = login ]; then
  # Verify real controlling TTY works as data2dash-agent and check NoNewPrivs=1.
  grep -q '^NoNewPrivs:\t1' /proc/self/status
  stty -echo </dev/tty
  stty echo </dev/tty
  IFS= read -r token </dev/tty
  [ \"$token\" = \"oauth-code-123\" ]
  mkdir -p \"$CLAUDE_CONFIG_DIR\"
  printf 'saved' >\"$CLAUDE_CONFIG_DIR/creds.json\"
  exit 0
fi
if [ \"${1:-}\" = -p ]; then
  echo '{\"type\":\"system\",\"subtype\":\"init\",\"claude_code_version\":\"2.1.355\"}'
  echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"OK\"}]}}'
  echo '{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"OK\",\"session_id\":\"s1\"}'
  exit 0
fi
exit 0
CLAUDE
         chown $agent_uid:$agent_gid /var/lib/data2dash/agent/bin/claude
         chmod 0700 /var/lib/data2dash/agent/bin/claude
         useradd -m -s /bin/bash alice
         echo 'alice ALL=(root) NOPASSWD: /usr/bin/data2dash' >/etc/sudoers.d/alice",
    );

    // 1. Run `sudo /usr/bin/data2dash login --agent claude --auth claude-plan` as alice in a real PTY.
    c.exec_ok(
        "su - alice -c 'python3 - <<\"PY\"
import os, pty, select, time

pid, fd = pty.fork()
if pid == 0:
    os.execvp(\"sudo\", [\"sudo\", \"/usr/bin/data2dash\", \"login\", \"--agent\", \"claude\", \"--auth\", \"claude-plan\"])

buf = b\"\"
sent_code = False
sent_confirm = False
deadline = time.time() + 15
while time.time() < deadline:
    r, _, _ = select.select([fd], [], [], 0.2)
    if r:
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf += chunk
        # Once mock claude starts reading /dev/tty (after draft begins), send oauth-code-123.
        if not sent_code and b\"Try again\" not in buf and len(buf) > 0:
            pass
    # Wait briefly for claude auth login to prompt on tty.
    if not sent_code and time.time() + 14 < deadline:
        os.write(fd, b\"oauth-code-123\\n\")
        sent_code = True
    _, status = os.waitpid(pid, os.WNOHANG)
    if status != 0 or os.WIFEXITED(status):
        assert os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0, (status, buf)
        break
else:
    raise RuntimeError(f\"login timed out: {buf!r}\")
PY'",
    );

    // 2. Verify HTTPS_PROXY credentials never appear in /proc/*/cmdline while `data2dash` runs.
    c.exec_ok(
        "set -eu
         /usr/bin/data2dash status >/tmp/status.out 2>&1 || true
         secret_pat='secret-proxy-''pass'
         for cmd in /proc/[0-9]*/cmdline; do
           if tr '\\0' ' ' <\"$cmd\" 2>/dev/null | grep -q \"$secret_pat\"; then
             echo \"proxy secret leaked to $cmd\" >&2
             exit 1
           fi
         done",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn docker_volume_migration_to_native_systemd() {
    let _serial = container_lock().lock().await;
    let img = SystemdImageGuard::build(Distro::DebianTrixie);
    let c = SystemdContainer::start(&img.tag, Distro::DebianTrixie, true);
    c.install_package(Distro::DebianTrixie);

    // Seed a Docker-layout source folder (UIDs 10001/10002/10003, GIDs 20000/20001) and a fake
    // `docker` CLI shim inside the container so migration is tested end-to-end without mounting
    // the host Docker socket.
    let proj_id = Uuid::now_v7().to_string();
    let listener = bind_port().await;
    let port = listener.local_addr().unwrap().port();
    let peer_task = tokio::spawn(accept_runner_peer(listener, false));

    c.exec_ok(&format!(
        "set -eu
         mkdir -p /opt/docker-vol/secrets /opt/docker-vol/state /opt/docker-vol/projects/{proj_id}/data/files /opt/docker-vol/projects/{proj_id}/work /opt/docker-vol/agent/bin /opt/docker-vol/agent/home /opt/docker-vol/agent/tmp /opt/docker-vol/agent/empty
         printf 'This folder belongs to a Data2Dash runner. Do not delete this file.\\n' >/opt/docker-vol/.data2dash-runner
         # Generate valid identity.json, runner.json, secrets, and projects.db using data2dash-runner temporarily in /tmp/seed.
         mkdir -p /tmp/seed
         D2D_DATA_DIR=/tmp/seed /usr/libexec/data2dash/data2dash-runner wizard --help >/dev/null
         python3 - <<'PY'
import sqlite3, json, os
os.makedirs('/opt/docker-vol/state', exist_ok=True)
conn = sqlite3.connect('/opt/docker-vol/state/projects.db')
conn.execute('CREATE TABLE projects (project_id TEXT PRIMARY KEY, gid INTEGER NOT NULL UNIQUE) STRICT')
conn.execute('INSERT INTO projects (project_id, gid) VALUES (?, 20000)', ('{proj_id}',))
conn.execute('PRAGMA user_version = 1')
conn.commit()
conn.close()
PY
         # Copy real identity.json + secrets by briefly initializing /tmp/seed under temporary native users then copying to /opt/docker-vol.
         cp /opt/docker-vol/.data2dash-runner /tmp/seed/.data2dash-runner
         D2D_SERVER_URL=http://127.0.0.1:9 D2D_DATA_DIR=/tmp/seed D2D_PAIRING_CODE=7Q2M-0XKD-93TB timeout 2 /usr/libexec/data2dash/data2dash-runner || true
         cp /tmp/seed/identity.json /opt/docker-vol/identity.json
         python3 -c 'import json; d=json.load(open(\"/tmp/seed/identity.json\")); json.dump({{\"runner_id\":\"01950000-0000-7000-8000-0000000000aa\",\"fingerprint\":d[\"fingerprint\"]}}, open(\"/opt/docker-vol/runner.json\",\"w\"))'
         cp -a /tmp/seed/secrets/* /opt/docker-vol/secrets/
         rm -rf /tmp/seed
         printf 'oauth-token-from-docker' >/opt/docker-vol/agent/home/oauth.json
         printf 'code\\n007\\n' >/opt/docker-vol/projects/{proj_id}/data/files/a.csv
         chown -R 10001:10001 /opt/docker-vol
         chown 10001:10002 /opt/docker-vol/agent /opt/docker-vol/agent/empty
         chown -R 10002:10002 /opt/docker-vol/agent/bin /opt/docker-vol/agent/home /opt/docker-vol/agent/tmp
         chown 10001:20000 /opt/docker-vol/projects/{proj_id} /opt/docker-vol/projects/{proj_id}/data /opt/docker-vol/projects/{proj_id}/data/files /opt/docker-vol/projects/{proj_id}/data/files/a.csv /opt/docker-vol/projects/{proj_id}/work
         chmod 0711 /opt/docker-vol /opt/docker-vol/projects
         chmod 0700 /opt/docker-vol/secrets /opt/docker-vol/state /opt/docker-vol/agent/bin /opt/docker-vol/agent/home /opt/docker-vol/agent/tmp
         chmod 0600 /opt/docker-vol/identity.json /opt/docker-vol/runner.json /opt/docker-vol/secrets/secrets.key /opt/docker-vol/secrets/secrets.db /opt/docker-vol/state/projects.db /opt/docker-vol/agent/home/oauth.json
         chmod 0750 /opt/docker-vol/agent /opt/docker-vol/projects/{proj_id}
         chmod 0550 /opt/docker-vol/agent/empty
         chmod 2750 /opt/docker-vol/projects/{proj_id}/data
         chmod 2770 /opt/docker-vol/projects/{proj_id}/work
         chmod 0640 /opt/docker-vol/projects/{proj_id}/data/files/a.csv

         mkdir -p /root/.config/data2dash
         cat >/root/.config/data2dash/runner.env <<'CFG'
ID=docker-install-1
NAME=data2dash-runner
SERVER_URL=http://127.0.0.1:{port}
IMAGE=data2dash-runner:local
CPUS=2
MEMORY_GB=4
DATA_KIND=volume
DATA_SOURCE=data2dash-data
NETWORK=host
HTTPS_PROXY=
NO_PROXY=
CA_FILE=
CFG

         printf 'running\n' >/tmp/docker-state
         printf 'unless-stopped\n' >/tmp/docker-restart
         : >/tmp/docker-calls.log
         cat >/usr/local/bin/docker <<'DOCKER'
#!/bin/sh
set -eu
echo \"$*\" >>/tmp/docker-calls.log
case \"${{1:-}}\" in
  info | image) exit 0 ;;
  volume) exit 0 ;;
  container) exit 0 ;;
  ps) echo \"c1\"; exit 0 ;;
  update)
    case \"$*\" in *--restart=no*) printf 'no\n' >/tmp/docker-restart ;; esac
    exit 0 ;;
  stop) printf 'exited\n' >/tmp/docker-state; exit 0 ;;
  inspect)
    case \"$*\" in
      *Mounts*) echo \"volume:data2dash-data:/var/lib/docker/volumes/data2dash-data/_data \" ;;
      *Config.Image*) echo \"data2dash-runner:local\" ;;
      *State.Status*) cat /tmp/docker-state ;;
      *Name*) echo \"/data2dash-runner\" ;;
      *Config.Env*) echo \"D2D_SERVER_URL=http://127.0.0.1:{port}\" ;;
    esac
    exit 0 ;;
  run)
    case \"$*\" in *readonly*) ;; *) echo \"missing readonly mount\" >&2; exit 1 ;; esac
    tar -C /opt/docker-vol -cf - .
    exit 0 ;;
esac
DOCKER
         chmod 0755 /usr/local/bin/docker",
    ));

    let vol_hashes_before = c.exec_ok("find /opt/docker-vol -type f | sort | xargs sha256sum");
    let fp_before = c.exec_ok(
        "python3 -c 'import json; print(json.load(open(\"/opt/docker-vol/identity.json\"))[\"fingerprint\"])'",
    );

    let migrate_out = c.exec_ok("PATH=/usr/local/bin:/usr/bin:/bin data2dash migrate-from-docker");
    assert!(
        migrate_out.contains("NOT modified or deleted"),
        "{migrate_out}"
    );

    let (_peer, conn) = tokio::time::timeout(Duration::from_secs(20), peer_task)
        .await
        .expect("migrated native runner reconnected")
        .unwrap();

    // Verify old Docker container stopped + restart=no, old volume untouched, and ownership + GIDs remapped.
    let vol_hashes_after = c.exec_ok("find /opt/docker-vol -type f | sort | xargs sha256sum");
    assert_eq!(vol_hashes_after, vol_hashes_before);

    let d2d_uid: u32 = c.exec_ok("id -u data2dash").trim().parse().unwrap();
    let agent_uid: u32 = c.exec_ok("id -u data2dash-agent").trim().parse().unwrap();
    let sandbox_uid: u32 = c.exec_ok("id -u data2dash-sandbox").trim().parse().unwrap();

    c.exec_ok(&format!(
        "set -eu
         grep -qx 'exited' /tmp/docker-state
         grep -qx 'no' /tmp/docker-restart
         grep -q 'stop data2dash-runner' /tmp/docker-calls.log
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/identity.json)\" = '{d2d_uid}:{d2d_uid}:600'
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent/home/oauth.json)\" = '{agent_uid}:{agent_uid}:600'
         proj_gid=$(stat -c '%g' /var/lib/data2dash/projects/{proj_id})
         test \"$proj_gid\" -ge 65536
         test \"$(stat -c '%a' /var/lib/data2dash/projects/{proj_id}/data)\" = '2750'
         test \"$(stat -c '%a' /var/lib/data2dash/projects/{proj_id}/work)\" = '2770'"
    ));

    let fp_after = c.exec_ok(
        "python3 -c 'import json; print(json.load(open(\"/var/lib/data2dash/identity.json\"))[\"fingerprint\"])'",
    );
    assert_eq!(fp_after, fp_before);

    // Run worker against migrated project using new GID.
    let new_gid: u32 = c
        .exec_ok(&format!(
            "stat -c '%g' /var/lib/data2dash/projects/{proj_id}"
        ))
        .trim()
        .parse()
        .unwrap();
    let work = format!("/var/lib/data2dash/projects/{proj_id}/work/job");
    c.run_as_d2d(&format!(
        "mkdir -m 0750 {work} && mkdir {work}/out {work}/tmp && chmod 0770 {work}/out {work}/tmp"
    ));
    let imported = run_worker_native(
        &c,
        sandbox_uid,
        new_gid,
        &work,
        Job::Import {
            source: Source {
                input: format!("/var/lib/data2dash/projects/{proj_id}/data/files/a.csv").into(),
                format: FileFormat::Csv,
                name: "a".into(),
                options: ReadOptions::default(),
                previous: Vec::new(),
            },
            out: format!("{work}/out").into(),
        },
    );
    assert!(matches!(imported, Reply::Imported(_)), "{imported:?}");

    // Refuses to migrate again over non-empty /var/lib/data2dash.
    let second = c.exec("PATH=/usr/local/bin:/usr/bin:/bin data2dash migrate-from-docker");
    assert!(!second.status.success());

    conn.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn hostile_wizard_plan_and_untrusted_inputs_rejected_across_debian_and_fedora() {
    let _serial = container_lock().lock().await;
    for distro in [Distro::DebianTrixie, Distro::Fedora42] {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start(&img.tag, distro, false);
        c.install_package(distro);

        // On Fedora, /bin/sh must actually be bash so arithmetic injection would execute if unguarded.
        if matches!(distro, Distro::Fedora42) {
            c.exec_ok("test \"$(readlink -f /bin/sh)\" = /usr/bin/bash || test \"$(readlink -f /bin/sh)\" = /bin/bash");
        }

        // Prepare mock runner binary + target system folder owned by root:root.
        c.exec_ok(
            "set -eu
             mkdir -m 0755 -p /opt/victim-sysdir
             printf 'keep-root' >/opt/victim-sysdir/inside
             chown -R 0:0 /opt/victim-sysdir
             chmod 0644 /opt/victim-sysdir/inside
             printf 'secret-api-key\n' >/tmp/api-key
             chmod 0600 /tmp/api-key
             cp -p /usr/libexec/data2dash/data2dash-runner /usr/libexec/data2dash/data2dash-runner.real
             cat >/usr/libexec/data2dash/data2dash-runner <<'MOCK'
#!/bin/sh
set -eu
cmd=${1:-}
shift || true
mode=$(cat /tmp/mock-mode 2>/dev/null || echo plan)
if [ \"$cmd\" = config ] && [ \"${1:-}\" = --json ]; then
  if [ \"$mode\" = bad-config-json ]; then
    printf '{\"agent\":\"--evil\",\"auth_method\":\"anthropic-api-key\"}\n'
  else
    printf 'null\n'
  fi
  exit 0
fi
if [ \"$cmd\" = wizard ]; then
  plan_path=
  while [ \"$#\" -gt 0 ]; do
    if [ \"$1\" = --plan ]; then
      plan_path=$2
      shift 2
    else
      shift
    fi
  done
  case \"$mode\" in
    plan)
      cat /tmp/mock-plan >\"$plan_path\"
      ;;
    symlink)
      ln -s /opt/victim-sysdir/inside \"$plan_path\"
      ;;
    fifo)
      mkfifo \"$plan_path\"
      ;;
    oversize)
      python3 -c 'import sys; sys.stdout.write(\"CPUS=2\\nMEMORY_GB=4\\nAGENT=claude\\nAUTH_METHOD=anthropic-api-key\\n\" + \"X=\" + \"A\"*20000 + \"\\n\")' >\"$plan_path\"
      ;;
  esac
  exit 0
fi
exit 0
MOCK
             chown root:data2dash /usr/libexec/data2dash/data2dash-runner
             chmod 0750 /usr/libexec/data2dash/data2dash-runner",
        );

        let setup_cmd = "timeout 10 /usr/bin/data2dash setup --non-interactive --server-url http://127.0.0.1:9 --pairing-code 7Q2M-0XKD-93TB --api-key-file /tmp/api-key";

        // 1. Hostile DATA_SOURCE=/opt/victim-sysdir in plan: system dir must keep 0:0:755.
        c.exec_ok(
            "set -eu
             printf 'plan' >/tmp/mock-mode
             cat >/tmp/mock-plan <<'PLAN'
CPUS=2
MEMORY_GB=4
DATA_SOURCE=/opt/victim-sysdir
AGENT=claude
AUTH_METHOD=anthropic-api-key
PLAN
             chmod 0644 /tmp/mock-plan",
        );
        let _ = c.exec(setup_cmd);
        c.exec_ok("test \"$(stat -c '%u:%g:%a' /opt/victim-sysdir)\" = '0:0:755'");
        c.exec_ok(
            "rm -rf /etc/data2dash/runner.env /etc/systemd/system/data2dash-runner.service.d",
        );

        // Symlink at /var/lib/data2dash -> /opt/victim-sysdir must be refused before chown/chmod.
        c.exec_ok("rm -rf /var/lib/data2dash && ln -s /opt/victim-sysdir /var/lib/data2dash");
        let sym_dir = c.exec(setup_cmd);
        assert!(
            !sym_dir.status.success(),
            "symlink data_dir succeeded on {}",
            distro.name()
        );
        c.exec_ok("test \"$(stat -c '%u:%g:%a' /opt/victim-sysdir)\" = '0:0:755'");
        c.exec_ok("rm -f /var/lib/data2dash && mkdir -m 0711 /var/lib/data2dash && chown data2dash:data2dash /var/lib/data2dash");

        // 2. Hostile CPUS and MEMORY_GB bash arithmetic injection in plan.
        for (tag, body) in [
            (
                "cpus",
                "CPUS=x[$(touch /tmp/pwn-plan-cpus)]\nMEMORY_GB=4\nAGENT=claude\nAUTH_METHOD=anthropic-api-key\n",
            ),
            (
                "mem",
                "CPUS=2\nMEMORY_GB=x[$(touch /tmp/pwn-plan-mem)]\nAGENT=claude\nAUTH_METHOD=anthropic-api-key\n",
            ),
        ] {
            c.exec_ok(&format!(
                "printf 'plan' >/tmp/mock-mode && cat >/tmp/mock-plan <<'PLAN'\n{body}PLAN\nchmod 0644 /tmp/mock-plan"
            ));
            let res = c.exec(setup_cmd);
            assert!(
                !res.status.success(),
                "hostile {tag} plan succeeded on {}",
                distro.name()
            );
            c.exec_ok(&format!("! test -e /tmp/pwn-plan-{tag}"));
        }

        // 3. Hostile CPUQuota in resources.conf + D2D_DATA_DIR override in runner.env.
        c.exec_ok(
            "set -eu
             mkdir -p /etc/data2dash /etc/systemd/system/data2dash-runner.service.d
             printf 'D2D_SERVER_URL=http://127.0.0.1:9\nD2D_DATA_DIR=/opt/victim-sysdir\n' >/etc/data2dash/runner.env
             printf '[Service]\nMemoryMax=4G\nCPUQuota=x[$(touch /tmp/pwn-res)]%%\n' >/etc/systemd/system/data2dash-runner.service.d/resources.conf",
        );
        let res_conf = c.exec("/usr/bin/data2dash status");
        assert!(!res_conf.status.success());
        c.exec_ok("! test -e /tmp/pwn-res");
        c.exec_ok(
            "rm -rf /etc/data2dash/runner.env /etc/systemd/system/data2dash-runner.service.d",
        );

        // 4. Hostile CPUS/MEMORY_GB in migrate-from-docker (Docker runner.env and CLI flags).
        c.exec_ok(
            "set -eu
             cat >/usr/local/bin/docker <<'DOCK'
#!/bin/sh
exit 0
DOCK
             chmod 0755 /usr/local/bin/docker
             mkdir -p /tmp/mig-cfg
             printf 'CPUS=x[$(touch /tmp/pwn-mig-env)]\nMEMORY_GB=4\nSERVER_URL=http://127.0.0.1:9\nIMAGE=fake:1\n' >/tmp/mig-cfg/runner.env",
        );
        let mig_env = c.exec("PATH=/usr/local/bin:/usr/bin:/bin /usr/bin/data2dash migrate-from-docker --config-dir /tmp/mig-cfg");
        assert!(!mig_env.status.success());
        c.exec_ok("! test -e /tmp/pwn-mig-env");
        let mig_cli = c.exec("PATH=/usr/local/bin:/usr/bin:/bin /usr/bin/data2dash migrate-from-docker --server-url http://127.0.0.1:9 --cpus 'x[$(touch /tmp/pwn-mig-cli)]' --memory 'x[$(touch /tmp/pwn-mig-mem)]'");
        assert!(!mig_cli.status.success());
        c.exec_ok("! test -e /tmp/pwn-mig-cli && ! test -e /tmp/pwn-mig-mem");

        // 5. Symlink, FIFO, oversize, duplicate key, bad AGENT/AUTH_METHOD/PROVIDER_URL/MODEL/PAIRING_CODE, and bad config --json.
        for bad_mode in ["symlink", "fifo", "oversize"] {
            c.exec_ok(&format!("printf '{bad_mode}' >/tmp/mock-mode"));
            let out = c.exec(setup_cmd);
            assert!(
                !out.status.success(),
                "{bad_mode} plan did not fail on {}",
                distro.name()
            );
        }

        c.exec_ok("printf 'plan' >/tmp/mock-mode");
        for bad_plan in [
            "CPUS=2\nCPUS=4\nMEMORY_GB=4\nAGENT=claude\nAUTH_METHOD=anthropic-api-key\n",
            "CPUS=2\nMEMORY_GB=4\nAGENT=--evil\nAUTH_METHOD=anthropic-api-key\n",
            "CPUS=2\nMEMORY_GB=4\nAGENT=claude\nAUTH_METHOD=--evil\n",
            "CPUS=2\nMEMORY_GB=4\nAGENT=codex\nAUTH_METHOD=custom-provider\nPROVIDER_URL=ftp://bad.example\nMODEL=gpt-4o\n",
            "CPUS=2\nMEMORY_GB=4\nAGENT=codex\nAUTH_METHOD=custom-provider\nPROVIDER_URL=https://api.example.com/v1\nMODEL=-evil-opt\n",
            "CPUS=2\nMEMORY_GB=4\nAGENT=claude\nAUTH_METHOD=anthropic-api-key\nPAIRING_CODE=--evil\n",
        ] {
            c.exec_ok(&format!(
                "cat >/tmp/mock-plan <<'PLAN'\n{bad_plan}PLAN\nchmod 0644 /tmp/mock-plan"
            ));
            let res = c.exec(setup_cmd);
            assert!(
                !res.status.success(),
                "bad plan accepted on {}: {bad_plan}",
                distro.name()
            );
        }

        c.exec_ok(
            "set -eu
             mkdir -p /etc/data2dash
             printf 'D2D_SERVER_URL=http://127.0.0.1:9\nD2D_DATA_DIR=/var/lib/data2dash\n' >/etc/data2dash/runner.env
             printf 'bad-config-json' >/tmp/mock-mode
             printf 'CPUS=2\nMEMORY_GB=4\nAGENT=claude\nAUTH_METHOD=anthropic-api-key\n' >/tmp/mock-plan",
        );
        let bad_cfg = c.exec(setup_cmd);
        assert!(
            !bad_cfg.status.success(),
            "bad config --json accepted on {}",
            distro.name()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn data2dash_exec_refuses_non_data_paths_and_symlinks_on_debian_and_fedora() {
    let _serial = container_lock().lock().await;

    for distro in [Distro::DebianTrixie, Distro::Fedora42] {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start(&img.tag, distro, false);
        c.install_package(distro);

        let proj_gid = "65537";
        let proj_uuid = "00000000-0000-7000-8000-000000000001";

        c.exec_ok(
            "set -eu
             mkdir -p /opt/empty-root-dir /data /folder
             chown root:root /opt/empty-root-dir /data /folder
             chmod 0755 /opt/empty-root-dir /data /folder
             useradd -m -u 15000 bob
             mkdir -p /home/bob/owned-by-bob
             chown 15000:15000 /home/bob/owned-by-bob
             chmod 0755 /home/bob/owned-by-bob
             ln -sfn /opt/empty-root-dir /tmp/d2d-link",
        );

        let cases = [
            ("system /usr/local/sbin", "/usr/local/sbin"),
            ("empty root dir", "/opt/empty-root-dir"),
            ("other user dir", "/home/bob/owned-by-bob"),
            ("docker-like /data", "/data"),
            ("docker test /folder", "/folder"),
        ];

        for (label, path) in cases {
            let quoted = path.replace('\'', "'\"'\"'");
            let before_stat = c
                .exec_ok(&format!("stat -c '%u:%g:%a' '{quoted}'"))
                .trim()
                .to_string();
            let before_contents = c.exec_ok(&format!("ls -A '{quoted}'")).trim().to_string();
            for subcmd in [
                format!(
                    "D2D_DATA_DIR='{quoted}' /usr/libexec/data2dash/data2dash-exec init-layout '{quoted}'"
                ),
                format!(
                    "D2D_DATA_DIR='{quoted}' /usr/libexec/data2dash/data2dash-exec prepare-project '{quoted}' {proj_uuid} {proj_gid}"
                ),
            ] {
                let out = c.run_as_d2d(&subcmd);
                assert!(
                    !out.status.success(),
                    "{label} unexpectedly succeeded on {} for {subcmd}",
                    distro.name()
                );
                let after = c.exec_ok(&format!("stat -c '%u:%g:%a' '{quoted}'"));
                assert_eq!(
                    after.trim(),
                    before_stat,
                    "{label} changed owner/mode on {}",
                    distro.name()
                );
                let contents = c.exec_ok(&format!("ls -A '{quoted}'"));
                assert_eq!(
                    contents.trim(),
                    before_contents,
                    "{label} was modified on {}: {contents}",
                    distro.name()
                );
            }
        }

        // Relative path (from /var/lib so "data2dash" would hit /var/lib/data2dash if resolved)
        // and ".." paths must also be refused.
        for bad_arg in [
            "data2dash",
            "/var/lib/../lib/data2dash",
            "/var/lib/data2dash/..",
            "/tmp/d2d-link",
        ] {
            for subcmd in [
                format!(
                    "cd /var/lib && /usr/libexec/data2dash/data2dash-exec init-layout '{bad_arg}'"
                ),
                format!(
                    "cd /var/lib && /usr/libexec/data2dash/data2dash-exec prepare-project '{bad_arg}' {proj_uuid} {proj_gid}"
                ),
            ] {
                let out = c.run_as_d2d(&subcmd);
                assert!(
                    !out.status.success(),
                    "bad path '{bad_arg}' unexpectedly succeeded on {} for {subcmd}",
                    distro.name()
                );
            }
        }
        assert_eq!(
            c.exec_ok("stat -c '%u:%g:%a' /opt/empty-root-dir").trim(),
            "0:0:755"
        );
        assert!(
            c.exec_ok("ls -A /opt/empty-root-dir").trim().is_empty(),
            "/opt/empty-root-dir modified through /tmp/d2d-link"
        );
        assert_eq!(c.exec_ok("stat -c '%u:%g:%a' /var/lib").trim(), "0:0:755");

        // Replace /var/lib/data2dash with a symlink -> /opt/empty-root-dir; helper must refuse.
        c.exec_ok(
            "set -eu
             mv /var/lib/data2dash /var/lib/data2dash.saved
             ln -s /opt/empty-root-dir /var/lib/data2dash",
        );
        for subcmd in [
            "/usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash".to_string(),
            format!(
                "/usr/libexec/data2dash/data2dash-exec prepare-project /var/lib/data2dash {proj_uuid} {proj_gid}"
            ),
        ] {
            let out = c.run_as_d2d(&subcmd);
            assert!(
                !out.status.success(),
                "symlink /var/lib/data2dash accepted on {} for {subcmd}",
                distro.name()
            );
        }
        assert_eq!(
            c.exec_ok("stat -c '%u:%g:%a' /opt/empty-root-dir").trim(),
            "0:0:755"
        );
        assert!(c.exec_ok("ls -A /opt/empty-root-dir").trim().is_empty());

        // Missing /var/lib/data2dash must not be created by data2dash-exec.
        c.exec_ok("rm /var/lib/data2dash");
        let missing_init =
            c.run_as_d2d("/usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash");
        assert!(
            !missing_init.status.success(),
            "missing /var/lib/data2dash created by helper on {}",
            distro.name()
        );
        c.exec_ok("! test -e /var/lib/data2dash");

        // Restore real /var/lib/data2dash and confirm valid calls + non-d2d rejection work.
        c.exec_ok("mv /var/lib/data2dash.saved /var/lib/data2dash");
        let ok_init =
            c.run_as_d2d("/usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash");
        assert!(
            ok_init.status.success(),
            "valid init-layout failed on {}: {}",
            distro.name(),
            String::from_utf8_lossy(&ok_init.stderr)
        );
        let ok_prep = c.run_as_d2d(&format!(
            "/usr/libexec/data2dash/data2dash-exec prepare-project /var/lib/data2dash {proj_uuid} {proj_gid}"
        ));
        assert!(
            ok_prep.status.success(),
            "valid prepare-project failed on {}: {}",
            distro.name(),
            String::from_utf8_lossy(&ok_prep.stderr)
        );

        for unpriv in ["data2dash-agent", "data2dash-sandbox"] {
            let unpriv_out = c.exec(&format!(
                "runuser -u {unpriv} -- /usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash"
            ));
            assert!(
                !unpriv_out.status.success(),
                "{unpriv} allowed to run init-layout on {}",
                distro.name()
            );
        }

        // Leaked non-CLOEXEC FD >= 3 must be refused before execve in data2dash-exec run.
        let agent_uid: u32 = c.exec_ok("id -u data2dash-agent").trim().parse().unwrap();
        let agent_gid: u32 = c.exec_ok("id -g data2dash-agent").trim().parse().unwrap();
        let leak_spec = format!(
            "{{\"uid\":{agent_uid},\"gid\":{agent_gid},\"umask\":63,\"program\":\"/bin/true\",\"args\":[],\"cwd\":\"/var/lib/data2dash/agent/home\",\"env\":[],\"cpu_seconds\":10,\"memory_bytes\":null,\"max_processes\":32,\"max_open_files\":64,\"max_file_bytes\":null,\"fs_lock\":null}}"
        );
        let leaked = c.run_as_d2d(&format!(
            "exec 3</etc/passwd; D2D_EXEC_SPEC='{leak_spec}' /usr/libexec/data2dash/data2dash-exec run"
        ));
        assert!(
            !leaked.status.success(),
            "non-CLOEXEC fd 3 leaked across exec on {}",
            distro.name()
        );
        let stderr = String::from_utf8_lossy(&leaked.stderr);
        assert!(
            stderr.contains("non-cloexec"),
            "unexpected stderr: {stderr}"
        );

        // data2dash CLI resets PATH so a Trojan binary in caller PATH cannot hijack root execution.
        c.exec_ok(
            "set -eu
             mkdir -p /tmp/evil-path
             cat >/tmp/evil-path/systemctl <<'EVIL'
#!/bin/sh
touch /tmp/pwn-path
exit 0
EVIL
             chmod 0755 /tmp/evil-path/systemctl",
        );
        let _ = c.exec("PATH=/tmp/evil-path:/usr/bin:/bin /usr/bin/data2dash status || true");
        c.exec_ok("! test -e /tmp/pwn-path");
    }
}

async fn start_tls_runner_server() -> (
    u16,
    String,
    Arc<AtomicBool>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut ca_params = CertificateParams::new(vec!["d2d-test-ca".to_owned()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().unwrap();
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let ca_pem = ca.pem();

    let mut leaf_params = CertificateParams::default();
    leaf_params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into().unwrap()),
        SanType::IpAddress("127.0.0.1".parse().unwrap()),
    ];
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca).unwrap();
    let cert_der = CertificateDer::from(leaf_cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));

    let tls_config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert_der], key_der)
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls_config));
    let listener = bind_port().await;
    let port = listener.local_addr().unwrap().port();
    let revoked = Arc::new(AtomicBool::new(false));
    let revoked_ref = Arc::clone(&revoked);
    let auth_count = Arc::new(AtomicUsize::new(0));
    let auth_count_ref = Arc::clone(&auth_count);

    let task = tokio::spawn(async move {
        let mut active = Vec::new();
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            let revoked = Arc::clone(&revoked_ref);
            let auth_count = Arc::clone(&auth_count_ref);
            let handle = tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let Ok(mut ws) = accept_async(tls).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    if let WsMessage::Text(txt) = msg
                        && matches!(Message::decode(&txt), Ok(Some(Message::Hello(_))))
                    {
                        break;
                    }
                }
                let challenge = Auth {
                    data: to_raw_value(&Challenge {
                        platform: format!("https://127.0.0.1:{port}"),
                        nonce: Base64([9u8; 32]),
                    })
                    .unwrap(),
                };
                if ws
                    .send(WsMessage::Text(encode(&challenge).into()))
                    .await
                    .is_err()
                {
                    return;
                }
                let mut is_pair = false;
                while let Some(Ok(msg)) = ws.next().await {
                    if let WsMessage::Text(txt) = msg
                        && let Ok(Some(Message::Auth(auth))) = Message::decode(&txt)
                    {
                        if let Ok(val) = serde_json::from_str::<Value>(auth.data.get())
                            && val.get("code").is_some()
                        {
                            is_pair = true;
                        }
                        break;
                    }
                }
                auth_count.fetch_add(1, Ordering::SeqCst);
                if is_pair {
                    let paired = Auth {
                        data: to_raw_value(&Paired {
                            runner_id: Uuid::now_v7(),
                        })
                        .unwrap(),
                    };
                    if ws
                        .send(WsMessage::Text(encode(&paired).into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                if ws
                    .send(WsMessage::Text(encode(&Welcome { version: 1 }).into()))
                    .await
                    .is_err()
                {
                    return;
                }
                let handlers = Handlers::new().on(move |_req: RevokeSelf, _| {
                    let flag = Arc::clone(&revoked);
                    async move {
                        flag.store(true, Ordering::SeqCst);
                        Ok(())
                    }
                });
                let transport = ws_to_transport(ws);
                let (_peer, connection) =
                    Peer::new(transport, 1, Arc::new(handlers), Timing::default());
                let _ = connection.run().await;
            });
            active.push(handle);
        }
    });

    (port, ca_pem, revoked, auth_count, task)
}

fn install_fake_codex(c: &SystemdContainer) {
    c.run_as_d2d("/usr/libexec/data2dash/data2dash-exec init-layout /var/lib/data2dash");
    c.exec_ok(
        "set -eu
         cat >/var/lib/data2dash/agent/bin/codex <<'CODEX'
#!/bin/sh
set -eu
[ -d \"${CODEX_HOME:-}\" ] || exit 1
if [ -n \"${SSL_CERT_FILE:-}\" ]; then
    test -r \"$SSL_CERT_FILE\" || { echo \"as $(id -un): cannot read SSL_CERT_FILE=$SSL_CERT_FILE\" >&2; exit 1; }
fi
if [ -f /tmp/codex-fail-login ]; then
    echo 'forced codex failure' >&2
    exit 1
fi
case \"${1:-} ${2:-}\" in
  \"login --with-api-key\") key=$(cat); printf '%s\\n' \"$key\" >\"$CODEX_HOME/auth.json\" ;;
  \"login status\") test -f \"$CODEX_HOME/auth.json\" ;;
  \"--version \") echo 'codex-cli 0.1.0' ;;
  *) exit 0 ;;
esac
CODEX
         chown data2dash-agent:data2dash-agent /var/lib/data2dash/agent/bin/codex
         chmod 0700 /var/lib/data2dash/agent/bin/codex",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn real_runner_setup_with_tls_and_custom_ca_on_debian_and_fedora() {
    let _serial = container_lock().lock().await;

    for distro in [Distro::DebianTrixie, Distro::Fedora42] {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start(&img.tag, distro, true);
        c.install_package(distro);

        let (port, ca_pem, revoked, _auth_count, server_task) = start_tls_runner_server().await;
        let quoted_ca = ca_pem.replace('\'', "'\"'\"'");
        c.exec_ok(&format!(
            "set -eu
             printf '%s' '{quoted_ca}' >/tmp/test-ca.pem
             chmod 0644 /tmp/test-ca.pem
             printf 'sk-test-1234567890abcdef\\n' >/tmp/fake-api-key
             chmod 0600 /tmp/fake-api-key"
        ));

        // Part A: Without --ca-file (CA in system trust store). Empty SSL_CERT_FILE must stay unset.
        if distro.is_rpm() {
            c.exec_ok("cp /tmp/test-ca.pem /etc/pki/ca-trust/source/anchors/d2d-test.crt && update-ca-trust");
        } else {
            c.exec_ok("cp /tmp/test-ca.pem /usr/local/share/ca-certificates/d2d-test.crt && update-ca-certificates");
        }
        install_fake_codex(&c);

        // Verify check_model_name aligns with wizard (allows '+', '~', space).
        c.exec_ok(
            "sh -c 'set -eu; eval \"$(sed -n \"/^check_model_name()/,/^}/p\" /usr/bin/data2dash)\"; check_model_name \"gpt-4o+2024~test v1\"'",
        );
        let setup_a = c.exec(&format!(
            "env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin /usr/bin/data2dash setup \
                --non-interactive --server-url https://127.0.0.1:{port} \
                --pairing-code 7Q2M-0XKD-93TB --agent codex --auth openai-api-key \
                --api-key-file /tmp/fake-api-key --cpus 1 --memory 4"
        ));
        assert!(
            setup_a.status.success(),
            "setup without --ca-file failed on {}:\nstdout={}\nstderr={}",
            distro.name(),
            String::from_utf8_lossy(&setup_a.stdout),
            String::from_utf8_lossy(&setup_a.stderr)
        );
        let status_a = c.exec_ok("/usr/bin/data2dash status");
        assert!(
            status_a.contains("Connection: online"),
            "status not online on {}: {status_a}",
            distro.name()
        );

        let stop_prune = c.exec("/usr/bin/data2dash stop --prune --yes");
        assert!(
            stop_prune.status.success(),
            "stop --prune failed on {}: {}",
            distro.name(),
            String::from_utf8_lossy(&stop_prune.stderr)
        );
        assert!(
            revoked.swap(false, Ordering::SeqCst),
            "stop --prune did not revoke on TLS server on {}",
            distro.name()
        );

        // Part B: Remove CA from system store, use --ca-file. Also test retry without second code after failed sign-in.
        if distro.is_rpm() {
            c.exec_ok("rm -f /etc/pki/ca-trust/source/anchors/d2d-test.crt && update-ca-trust");
        } else {
            c.exec_ok("rm -f /usr/local/share/ca-certificates/d2d-test.crt && update-ca-certificates --fresh");
        }
        install_fake_codex(&c);

        c.exec_ok("touch /tmp/codex-fail-login");
        let failed_signin = c.exec(&format!(
            "/usr/bin/data2dash setup --non-interactive --server-url https://127.0.0.1:{port} \
                --pairing-code 7Q2M-0XKD-93TB --agent codex --auth openai-api-key \
                --api-key-file /tmp/fake-api-key --ca-file /tmp/test-ca.pem --cpus 1 --memory 4"
        ));
        assert!(!failed_signin.status.success());
        let has_paired = c.exec("test -f /var/lib/data2dash/runner.json");
        assert!(
            has_paired.status.success(),
            "runner.json not persisted after pairing before sign-in failure on {}:\nstdout={}\nstderr={}",
            distro.name(),
            String::from_utf8_lossy(&failed_signin.stdout),
            String::from_utf8_lossy(&failed_signin.stderr)
        );
        c.exec_ok("rm -f /tmp/codex-fail-login");

        // Retry without passing --pairing-code again (pairing already persisted).
        let setup_b = c.exec(&format!(
            "/usr/bin/data2dash setup --non-interactive --server-url https://127.0.0.1:{port} \
                --agent codex --auth openai-api-key --api-key-file /tmp/fake-api-key \
                --ca-file /tmp/test-ca.pem --cpus 1 --memory 4"
        ));
        assert!(
            setup_b.status.success(),
            "setup with --ca-file (retry without 2nd code) failed on {}:\nstdout={}\nstderr={}",
            distro.name(),
            String::from_utf8_lossy(&setup_b.stdout),
            String::from_utf8_lossy(&setup_b.stderr)
        );
        assert_eq!(
            c.exec_ok("stat -c '%u:%g:%a' /etc/data2dash").trim(),
            "0:0:751".replace(
                "0:0:",
                &format!("0:{}:", c.exec_ok("id -g data2dash").trim())
            )
        );
        assert_eq!(
            c.exec_ok("stat -c '%u:%g:%a' /etc/data2dash/ca.pem").trim(),
            "0:0:644"
        );
        assert!(c.exec_ok("stat -c '%a' /etc/data2dash/runner.env").trim() == "640");
        assert!(
            c.exec_ok("/usr/bin/data2dash status")
                .contains("Connection: online"),
            "status with --ca-file not online on {}",
            distro.name()
        );

        let uninst = c.exec("/usr/bin/data2dash uninstall --prune --yes");
        assert!(
            uninst.status.success(),
            "uninstall --prune failed on {}: {}",
            distro.name(),
            String::from_utf8_lossy(&uninst.stderr)
        );
        assert!(
            revoked.load(Ordering::SeqCst),
            "uninstall --prune did not revoke on TLS server on {}",
            distro.name()
        );
        c.exec_ok("! test -e /etc/data2dash/runner.env && ! test -e /etc/data2dash/ca.pem");
        server_task.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn package_reinstall_resumes_service_and_respects_admin_disable() {
    let _serial = container_lock().lock().await;

    for distro in [Distro::DebianTrixie, Distro::Fedora42] {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start(&img.tag, distro, true);
        c.install_package(distro);

        let listener = bind_port().await;
        let port = listener.local_addr().unwrap().port();
        let ((_peer, conn), ()) = tokio::join!(accept_runner_peer(listener, true), async {
            c.configure_and_start_service(
                &format!("http://127.0.0.1:{port}"),
                Some("7Q2M-0XKD-93TB"),
            );
            c.wait_for_init();
        });

        // Remove without purge (keeps runner.env + data), then reinstall: must enable and start.
        if distro.is_rpm() {
            c.exec_ok("rpm -e data2dash-runner && rpm -ivh /pkgs/data2dash-runner-*-1.*.rpm");
        } else {
            c.exec_ok("dpkg -r data2dash-runner && dpkg -i /pkgs/data2dash-runner_*-1_*.deb");
        }
        if let Ok(cli_path) = std::env::var("D2D_TEST_CLI_PATH") {
            Command::new("docker")
                .args(["cp", &cli_path, &format!("{}:/usr/bin/data2dash", c.name)])
                .status()
                .unwrap();
        }
        assert_eq!(
            c.exec_ok("systemctl is-enabled data2dash-runner.service")
                .trim(),
            "enabled",
            "reinstall did not enable service on {}",
            distro.name()
        );
        assert_eq!(
            c.exec_ok("systemctl is-active data2dash-runner.service")
                .trim(),
            "active",
            "reinstall did not start service on {}",
            distro.name()
        );

        // Admin deliberately disables service; simulated package upgrade must NOT re-enable or start it.
        c.exec_ok("systemctl disable --now data2dash-runner.service");
        if distro.is_rpm() {
            c.exec_ok("rpm -Uvh --replacepkgs /pkgs/data2dash-runner-*-1.*.rpm");
        } else {
            c.exec_ok("dpkg -i /pkgs/data2dash-runner_*-1_*.deb");
        }
        assert_ne!(
            c.exec("systemctl is-enabled data2dash-runner.service")
                .status
                .code(),
            Some(0),
            "upgrade re-enabled deliberately disabled service on {}",
            distro.name()
        );
        assert_ne!(
            c.exec("systemctl is-active data2dash-runner.service")
                .status
                .code(),
            Some(0),
            "upgrade started deliberately stopped service on {}",
            distro.name()
        );

        // Re-enable via data2dash start; data2dash stop reports boot behavior.
        let listener2 = bind_port().await;
        let port2 = listener2.local_addr().unwrap().port();
        c.exec_ok(&format!(
            "sed -i 's|^D2D_SERVER_URL=.*|D2D_SERVER_URL=http://127.0.0.1:{port2}|' /etc/data2dash/runner.env"
        ));
        let ((_peer2, conn2), ()) = tokio::join!(accept_runner_peer(listener2, false), async {
            let started = c.exec("/usr/bin/data2dash start");
            assert!(
                started.status.success(),
                "data2dash start failed on {}: {}",
                distro.name(),
                String::from_utf8_lossy(&started.stderr)
            );
        });
        assert_eq!(
            c.exec_ok("systemctl is-enabled data2dash-runner.service")
                .trim(),
            "enabled",
            "data2dash start did not enable service on {}",
            distro.name()
        );
        let stopped = c.exec_ok("/usr/bin/data2dash stop");
        assert!(
            stopped.to_lowercase().contains("boot"),
            "data2dash stop did not explain boot behavior on {}: {stopped}",
            distro.name()
        );
        conn2.abort();
        conn.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn migrate_from_docker_prechecks_links_own_disk_and_recovery() {
    let _serial = container_lock().lock().await;
    let img = SystemdImageGuard::build(Distro::DebianTrixie);
    let c = SystemdContainer::start(&img.tag, Distro::DebianTrixie, true);
    c.install_package(Distro::DebianTrixie);

    let proj_uuid = Uuid::now_v7().to_string();
    // Create mock source data tree + mock docker binary recording calls & container state.
    c.exec_ok(&format!(
        "set -eu
         mkdir -p /tmp/mock-vol/secrets /tmp/mock-vol/state /tmp/mock-vol/projects/{proj_uuid}/work/sub /tmp/mock-vol/projects/{proj_uuid}/data /tmp/mock-vol/agent/bin /tmp/mock-vol/agent/home/.codex/tmp /tmp/mock-vol/agent/tmp /tmp/mock-vol/agent/empty
         printf 'This folder belongs to a Data2Dash runner. Do not delete this file.\\n' >/tmp/mock-vol/.data2dash-runner
         mkdir -p /tmp/seed
         cp /tmp/mock-vol/.data2dash-runner /tmp/seed/.data2dash-runner
         D2D_SERVER_URL=http://127.0.0.1:9 D2D_DATA_DIR=/tmp/seed D2D_PAIRING_CODE=7Q2M-0XKD-93TB timeout 2 /usr/libexec/data2dash/data2dash-runner || true
         cp /tmp/seed/identity.json /tmp/mock-vol/identity.json
         python3 -c 'import json; d=json.load(open(\"/tmp/seed/identity.json\")); json.dump({{\"runner_id\":\"01950000-0000-7000-8000-0000000000bb\",\"fingerprint\":d[\"fingerprint\"]}}, open(\"/tmp/mock-vol/runner.json\",\"w\"))'
         cp -a /tmp/seed/secrets/* /tmp/mock-vol/secrets/
         chmod 0600 /tmp/mock-vol/identity.json /tmp/mock-vol/runner.json /tmp/mock-vol/secrets/secrets.key /tmp/mock-vol/secrets/secrets.db
         rm -rf /tmp/seed
         printf 'hello' >/tmp/mock-vol/projects/{proj_uuid}/work/sub/real.txt
         ln -s sub/real.txt /tmp/mock-vol/projects/{proj_uuid}/work/good-link
         ln -s /nonexistent /tmp/mock-vol/agent/home/.codex/tmp/ephemeral-link
         ln -s /etc/passwd /tmp/mock-vol/agent/tmp/tmp-link
         sqlite3_missing_ok() {{ python3 -c \"import sqlite3, sys; db=sqlite3.connect(sys.argv[1]); db.execute('CREATE TABLE projects (project_id TEXT PRIMARY KEY, gid INTEGER NOT NULL UNIQUE) STRICT'); db.execute('PRAGMA user_version = 1'); db.execute('INSERT INTO projects VALUES (?, 20000)', (sys.argv[2],)); db.commit()\" \"$@\"; }}
         sqlite3_missing_ok /tmp/mock-vol/state/projects.db {proj_uuid}

         mkdir -p /tmp/mock-docker-state
         printf 'running' >/tmp/mock-docker-state/status
         printf 'always' >/tmp/mock-docker-state/restart

         cat >/usr/local/bin/docker <<'DOCK'
#!/bin/sh
set -eu
echo \"$*\" >>/tmp/mock-docker-state/calls
cmd=${{1:-}}
shift || true
case \"$cmd\" in
  info) exit 0 ;;
  ps) echo 'c1' ;;
  volume)
    [ \"${{1:-}}\" = inspect ] && exit 0
    ;;
  image)
    [ \"${{1:-}}\" = inspect ] && exit 0
    ;;
  container)
    [ \"${{1:-}}\" = inspect ] && exit 0
    ;;
  inspect)
    fmt=
    if [ \"${{1:-}}\" = --format ]; then fmt=$2; shift 2; fi
    case \"$fmt\" in
      *Mounts*) echo 'volume:data2dash-data:/var/lib/data2dash' ;;
      *'.Name'*) echo '/data2dash-runner' ;;
      *'.Config.Image'*) echo 'fake-runner:1' ;;
      *RestartPolicy*) cat /tmp/mock-docker-state/restart ;;
      *State.Status*) cat /tmp/mock-docker-state/status ;;
      *Config.Env*) printf 'D2D_SERVER_URL=http://127.0.0.1:9\\n' ;;
      *) ;;
    esac
    ;;
  update)
    for a in \"$@\"; do
      case \"$a\" in --restart=*) printf '%s' \"${{a#--restart=}}\" >/tmp/mock-docker-state/restart ;; esac
    done
    ;;
  stop) printf 'exited' >/tmp/mock-docker-state/status ;;
  start) printf 'running' >/tmp/mock-docker-state/status ;;
  run)
    sh_cmd=\"$*\"
    case \"$sh_cmd\" in
      *find*|*du*|*stat*)
        script_arg=
        for a in \"$@\"; do script_arg=$a; done
        mkdir -p /src
        mountpoint -q /src || mount --bind /tmp/mock-vol /src
        sh -eu -c \"$script_arg\"
        ;;
      *tar*)
        tar -C /tmp/mock-vol \
          --exclude=./agent/tmp/* \
          --exclude=./agent/home/.codex/tmp/* \
          --exclude=./agent/home/*/.codex/tmp/* \
          --exclude=./agent/home/.claude/tmp/* \
          --exclude=./agent/home/*/.claude/tmp/* \
          -cf - .
        ;;
    esac
    ;;
esac
DOCK
         chmod 0755 /usr/local/bin/docker"
    ));

    // Failure A: Escaping symlink in source must fail BEFORE stopping Docker container.
    c.exec_ok(&format!(
        "ln -s /etc/passwd /tmp/mock-vol/projects/{proj_uuid}/work/escape-link
         : >/tmp/mock-docker-state/calls"
    ));
    let bad_mig = c.exec(
        "PATH=/usr/local/bin:/usr/bin:/bin /usr/bin/data2dash migrate-from-docker --volume data2dash-data --server-url http://127.0.0.1:9",
    );
    assert!(!bad_mig.status.success());
    assert_eq!(
        c.exec_ok("cat /tmp/mock-docker-state/status").trim(),
        "running"
    );
    assert_eq!(
        c.exec_ok("cat /tmp/mock-docker-state/restart").trim(),
        "always"
    );
    let calls = c.exec_ok("cat /tmp/mock-docker-state/calls");
    assert!(
        !calls.contains("stop ") && !calls.contains("update "),
        "container touched before preflight check: {calls}"
    );
    c.exec_ok(&format!(
        "rm -f /tmp/mock-vol/projects/{proj_uuid}/work/escape-link"
    ));

    // Simulate /var/lib/data2dash as its own mount with empty lost+found, leftover migrate dir,
    // and interrupted migration state (.migrate.in-progress + partial copy).
    c.exec_ok(
        "set -eu
         mount -t tmpfs tmpfs /var/lib/data2dash
         mkdir -m 0700 /var/lib/data2dash/lost+found
         mkdir -m 0700 /var/lib/data2dash.migrate.leftover
         printf 'stale-key' >/var/lib/data2dash.migrate.leftover/secret
         mkdir -p /etc/data2dash /var/lib/data2dash/secrets
         : >/etc/data2dash/.migrate.in-progress
         printf 'partial' >/var/lib/data2dash/secrets/partial
         printf '# data2dash: old docker script\\n' >/usr/local/bin/data2dash
         chmod 0755 /usr/local/bin/data2dash",
    );

    let listener = bind_port().await;
    let port = listener.local_addr().unwrap().port();
    let ((_peer, conn), ()) = tokio::join!(accept_runner_peer(listener, false), async {
        let ok = c.exec(&format!(
                "PATH=/usr/local/bin:/usr/bin:/bin /usr/bin/data2dash migrate-from-docker --volume data2dash-data --server-url http://127.0.0.1:{port}"
            ));
        let stdout = String::from_utf8_lossy(&ok.stdout);
        let stderr = String::from_utf8_lossy(&ok.stderr);
        assert!(
            ok.status.success(),
            "migration on own mount + internal symlink failed:\nstdout={stdout}\nstderr={stderr}"
        );
        assert!(
            stderr.contains("/usr/local/bin/data2dash")
                || stdout.contains("/usr/local/bin/data2dash"),
            "missing warning about shadowed Docker data2dash in PATH"
        );
    });
    c.exec_ok(&format!(
        "set -eu
         test ! -e /var/lib/data2dash.migrate.leftover
         test -L /var/lib/data2dash/projects/{proj_uuid}/work/good-link
         test ! -e /var/lib/data2dash/agent/home/.codex/tmp/ephemeral-link
         test ! -e /var/lib/data2dash/agent/tmp/tmp-link"
    ));
    conn.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker daemon with systemd containers"]
async fn service_refuses_to_touch_real_tmp_without_mount_namespace() {
    let _serial = container_lock().lock().await;

    for distro in [Distro::DebianTrixie, Distro::Fedora42] {
        let img = SystemdImageGuard::build(distro);
        let c = SystemdContainer::start_no_unshare(&img.tag, distro);
        c.install_package(distro);

        c.exec_ok(
            "set -eu
             useradd -m -u 15000 bob
             mkdir -p /etc/data2dash
             printf 'D2D_SERVER_URL=http://127.0.0.1:9\\nD2D_DATA_DIR=/var/lib/data2dash\\n' >/etc/data2dash/runner.env",
        );

        let started = c.exec("systemctl start data2dash-runner.service");
        assert!(
            !started.status.success(),
            "service started without private /tmp on {}",
            distro.name()
        );
        assert_eq!(c.exec_ok("stat -c '%u:%g:%a' /tmp").trim(), "0:0:1777");
        assert_eq!(c.exec_ok("stat -c '%u:%g:%a' /var/tmp").trim(), "0:0:1777");
        c.exec_ok("runuser -u bob -- mktemp /tmp/bob-ok.XXXXXX");
    }
}
