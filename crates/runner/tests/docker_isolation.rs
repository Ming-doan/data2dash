//! End-to-end Docker container isolation tests proving the security invariants of issue #16.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use data2dash_protocol::{
    CallError, Handlers, Item, Peer,
    files::{FileFormat, ReadOptions},
    identity::{Base64, Challenge, Paired},
    limits::Timing,
    message::{Auth, Message, Welcome, encode},
    scripts::{RunScript, ScriptErrorCode, ScriptEvent},
    transport::{CloseReason, Frame, Transport, TransportError},
    worker::{Job, JobRequest, Reply, Source, StreamEnd, StreamHeader, TableFile},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json, value::to_raw_value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Notify,
};
use tokio_tungstenite::{
    accept_async,
    tungstenite::{Error as WsError, Message as WsMessage, protocol::CloseFrame},
};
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
        let tag = "data2dash-runner:isolation-test";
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

struct VolumeGuard(String);

impl VolumeGuard {
    fn new(prefix: &str) -> Self {
        let name = format!("d2d-16-{prefix}-{}", Uuid::now_v7().simple());
        let out = Command::new("docker")
            .args(["volume", "create", &name])
            .output()
            .expect("docker volume create must run");
        assert!(
            out.status.success(),
            "docker volume create failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Self(name)
    }

    fn mount_arg(&self) -> String {
        format!("type=volume,src={},dst=/var/lib/data2dash", self.0)
    }
}

impl Drop for VolumeGuard {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["volume", "rm", "-f", &self.0])
            .output();
    }
}

struct ContainerGuard(String);

impl ContainerGuard {
    fn new(name: String) -> Self {
        Self(name)
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.0])
            .output();
    }
}

fn docker_exec(container: &str, cmd: &str) -> Output {
    Command::new("docker")
        .args(["exec", container, "/bin/sh", "-c", cmd])
        .output()
        .expect("docker exec must run")
}

fn exec_spec_json(uid: u32, gid: u32, umask: u32, cwd: &str, script: &str) -> String {
    json!({
        "uid": uid,
        "gid": gid,
        "umask": umask,
        "program": "/bin/sh",
        "args": ["-c", script],
        "cwd": cwd,
        "env": [
            ["HOME", if uid == 10002 { "/var/lib/data2dash/agent/home" } else { cwd }],
            ["TMPDIR", if uid == 10002 { "/var/lib/data2dash/agent/tmp" } else { cwd }],
            ["PATH", "/usr/local/bin:/usr/bin:/bin"]
        ],
        "cpu_seconds": 15,
        "memory_bytes": null,
        "max_processes": 32,
        "max_open_files": 256,
        "max_file_bytes": null
    })
    .to_string()
}

fn run_as_role(container: &str, uid: u32, gid: u32, umask: u32, cwd: &str, script: &str) -> Output {
    let spec = exec_spec_json(uid, gid, umask, cwd, script);
    Command::new("docker")
        .args([
            "exec",
            "-e",
            &format!("D2D_EXEC_SPEC={spec}"),
            container,
            "/usr/local/libexec/data2dash-exec",
            "run",
        ])
        .output()
        .expect("docker exec data2dash-exec must run")
}

fn start_runner_container(name: &str, vol: &VolumeGuard, extra_args: &[&str]) -> ContainerGuard {
    let mut cmd = Command::new("docker");
    cmd.args(["run", "-d", "--name", name, "--mount", &vol.mount_arg()]);
    cmd.args(extra_args);
    cmd.arg(runner_image());
    let out = cmd.output().expect("docker run must execute");
    assert!(
        out.status.success(),
        "docker run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    ContainerGuard::new(name.to_owned())
}

fn wait_for_runner_init(container: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let out = docker_exec(
            container,
            "test -f /var/lib/data2dash/identity.json && \
             test -f /var/lib/data2dash/secrets/secrets.key && \
             test -f /var/lib/data2dash/secrets/secrets.db && \
             test -f /var/lib/data2dash/state/projects.db && \
             test -S /run/data2dash/health.sock",
        );
        if out.status.success() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let logs = Command::new("docker")
        .args(["logs", container])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    panic!("runner container did not initialize files in time; logs:\n{logs}");
}

#[test]
#[ignore = "requires Docker daemon"]
fn image_contains_no_ai_vendor_binaries() {
    let image = runner_image();
    let out = Command::new("docker")
        .args([
            "run",
            "--rm",
            "--entrypoint",
            "/bin/sh",
            image,
            "-c",
            "set -eu
             for bin in claude codex agy; do
               if command -v \"$bin\" >/dev/null 2>&1; then
                 echo \"found $bin on PATH\" >&2
                 exit 1
               fi
               found=$(find / -xdev -name \"$bin\" 2>/dev/null || true)
               if [ -n \"$found\" ]; then
                 echo \"found $bin at $found\" >&2
                 exit 1
               fi
             done
             setuid=$(find / -xdev -perm /6000 -type f 2>/dev/null || true)
             test -z \"$setuid\"",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "requires Docker daemon"]
fn container_runs_without_privileged_or_docker_socket() {
    let vol = VolumeGuard::new("priv");
    let name = format!("d2d-16-priv-{}", Uuid::now_v7().simple());
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&name);

    let inspect = Command::new("docker")
        .args(["inspect", &name])
        .output()
        .unwrap();
    assert!(inspect.status.success());
    let info: Vec<Value> = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(info[0]["HostConfig"]["Privileged"], Value::Bool(false));
    let mounts = info[0]["Mounts"].as_array().unwrap();
    assert!(
        !mounts
            .iter()
            .any(|m| m["Source"].as_str().unwrap_or("").contains("docker.sock")),
        "unexpected docker.sock mount: {mounts:?}"
    );

    let out = docker_exec(&name, "id -u && grep '^CapEff:' /proc/self/status");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("10001"), "{stdout}");
    assert!(stdout.contains("CapEff:\t0000000000000000"), "{stdout}");
}

#[test]
#[ignore = "requires Docker daemon"]
fn agent_and_sandbox_cannot_read_secrets_keys_or_other_projects() {
    let vol = VolumeGuard::new("iso");
    let name = format!("d2d-16-iso-{}", Uuid::now_v7().simple());
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&name);

    let proj_a = Uuid::now_v7().to_string();
    let proj_b = Uuid::now_v7().to_string();
    let setup = format!(
        "set -eu
         printf '{{\"runner_id\":\"00000000-0000-0000-0000-000000000001\",\"fingerprint\":\"fp\"}}' > /var/lib/data2dash/runner.json
         chmod 0600 /var/lib/data2dash/runner.json
         printf '{{\"version\":3,\"sources\":[\"secret-leak.ts\"],\"names\":[],\"mappings\":\"AAAA\"}}' > /var/lib/data2dash/probe-map.json
         chmod 0644 /var/lib/data2dash/probe-map.json
         /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj_a} 20000
         /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj_b} 20001
         printf 'project-a-data' > /var/lib/data2dash/projects/{proj_a}/data/marker.txt
         chmod 0644 /var/lib/data2dash/projects/{proj_a}/data/marker.txt
         printf 'project-b-data' > /var/lib/data2dash/projects/{proj_b}/data/marker.txt
         chmod 0644 /var/lib/data2dash/projects/{proj_b}/data/marker.txt"
    );
    let setup_out = docker_exec(&name, &setup);
    assert!(
        setup_out.status.success(),
        "setup stderr={}",
        String::from_utf8_lossy(&setup_out.stderr)
    );

    // 1. Verify agent (UID 10002) isolation.
    let agent_script = format!(
        "set -eu
         id -u | grep -qx 10002
         grep -q 'NoNewPrivs:\t1' /proc/self/status
         grep -q 'CapEff:\t0000000000000000' /proc/self/status
         for p in \
           /var/lib/data2dash/identity.json \
           /var/lib/data2dash/runner.json \
           /var/lib/data2dash/secrets/secrets.key \
           /var/lib/data2dash/secrets/secrets.db \
           /var/lib/data2dash/state/projects.db; do
           if cat \"$p\" >/dev/null 2>&1 || test -r \"$p\"; then
             echo \"agent unexpectedly read $p\" >&2
             exit 1
           fi
         done
         for d in \
           /var/lib/data2dash/secrets \
           /var/lib/data2dash/projects/{proj_a} \
           /var/lib/data2dash/projects/{proj_b} \
           /run/data2dash; do
           if ls \"$d\" >/dev/null 2>&1 || test -e /run/data2dash/health.sock; then
             echo \"agent unexpectedly accessed $d\" >&2
             exit 1
           fi
         done
         if ls /var/lib/data2dash >/dev/null 2>&1; then
           echo 'agent unexpectedly listed /var/lib/data2dash' >&2
           exit 1
         fi
         test ! -x /usr/local/libexec/data2dash-exec
         echo ok > /var/lib/data2dash/agent/home/probe.txt
         echo ok > /var/lib/data2dash/agent/bin/probe.bin
         if touch /var/lib/data2dash/agent/empty/deny.txt 2>/dev/null; then
           echo 'agent unexpectedly wrote agent/empty' >&2
           exit 1
         fi
         if rmdir /var/lib/data2dash/agent/empty 2>/dev/null || rmdir /var/lib/data2dash/agent/home 2>/dev/null || ln -s /var/lib/data2dash/secrets/secrets.key /var/lib/data2dash/agent/evil 2>/dev/null; then
           echo 'agent unexpectedly modified /var/lib/data2dash/agent' >&2
           exit 1
         fi"
    );
    let agent_out = run_as_role(
        &name,
        10002,
        10002,
        0o077,
        "/var/lib/data2dash/agent/empty",
        &agent_script,
    );
    assert!(
        agent_out.status.success(),
        "agent stdout={} stderr={}",
        String::from_utf8_lossy(&agent_out.stdout),
        String::from_utf8_lossy(&agent_out.stderr)
    );

    // 2. Verify sandbox(project_a) isolation.
    let sandbox_a_script = format!(
        "set -eu
         id -u | grep -qx 10003
         id -g | grep -qx 20000
         grep -q 'NoNewPrivs:\t1' /proc/self/status
         grep -q 'CapEff:\t0000000000000000' /proc/self/status
         test \"$(cat /var/lib/data2dash/projects/{proj_a}/data/marker.txt)\" = 'project-a-data'
         echo 'sandbox-a-wrote' > /var/lib/data2dash/projects/{proj_a}/work/out.txt
         if touch /var/lib/data2dash/projects/{proj_a}/data/deny.txt 2>/dev/null; then
           echo 'sandbox_a wrote read-only data/' >&2
           exit 1
         fi
         for p in \
           /var/lib/data2dash/projects/{proj_b}/data/marker.txt \
           /var/lib/data2dash/identity.json \
           /var/lib/data2dash/runner.json \
           /var/lib/data2dash/secrets/secrets.key \
           /var/lib/data2dash/secrets/secrets.db \
           /var/lib/data2dash/state/projects.db; do
           if cat \"$p\" >/dev/null 2>&1 || test -r \"$p\"; then
             echo \"sandbox_a unexpectedly read $p\" >&2
             exit 1
           fi
         done
         for d in \
           /var/lib/data2dash/projects/{proj_b}/work \
           /var/lib/data2dash/agent/home \
           /var/lib/data2dash/secrets; do
           if ls \"$d\" >/dev/null 2>&1; then
             echo \"sandbox_a unexpectedly listed $d\" >&2
             exit 1
           fi
         done
         if touch /tmp/sandbox-deny.txt 2>/dev/null; then
           echo 'sandbox_a unexpectedly wrote /tmp' >&2
           exit 1
         fi
         test ! -x /usr/local/libexec/data2dash-exec"
    );
    let sa_out = run_as_role(
        &name,
        10003,
        20000,
        0o027,
        &format!("/var/lib/data2dash/projects/{proj_a}/work"),
        &sandbox_a_script,
    );
    assert!(
        sa_out.status.success(),
        "sandbox_a stdout={} stderr={}",
        String::from_utf8_lossy(&sa_out.stdout),
        String::from_utf8_lossy(&sa_out.stderr)
    );

    // 3. Verify sandbox(project_b) cannot read project_a's data/ or work/.
    let sandbox_b_script = format!(
        "set -eu
         id -g | grep -qx 20001
         for p in \
           /var/lib/data2dash/projects/{proj_a}/data/marker.txt \
           /var/lib/data2dash/projects/{proj_a}/work/out.txt; do
           if cat \"$p\" >/dev/null 2>&1; then
             echo \"sandbox_b unexpectedly read $p\" >&2
             exit 1
           fi
         done"
    );
    let sb_out = run_as_role(
        &name,
        10003,
        20001,
        0o027,
        &format!("/var/lib/data2dash/projects/{proj_b}/work"),
        &sandbox_b_script,
    );
    assert!(
        sb_out.status.success(),
        "sandbox_b stdout={} stderr={}",
        String::from_utf8_lossy(&sb_out.stdout),
        String::from_utf8_lossy(&sb_out.stderr)
    );
}

#[test]
#[ignore = "requires Docker daemon"]
fn recreating_container_with_same_volume_preserves_state() {
    let vol = VolumeGuard::new("persist");
    let c1 = format!("d2d-16-p1-{}", Uuid::now_v7().simple());
    let guard1 = start_runner_container(
        &c1,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&c1);

    let proj = Uuid::now_v7().to_string();
    let prep = format!(
        "set -eu
         /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj} 20000
         printf 'persisted-project-file' > /var/lib/data2dash/projects/{proj}/data/keep.txt
         sha256sum /var/lib/data2dash/identity.json /var/lib/data2dash/secrets/secrets.key
         chmod 0755 /var/lib/data2dash
         chmod 0644 /var/lib/data2dash/secrets/secrets.key"
    );
    let prep_out = docker_exec(&c1, &prep);
    assert!(
        prep_out.status.success(),
        "prep stderr={}",
        String::from_utf8_lossy(&prep_out.stderr)
    );
    let hashes_before = String::from_utf8(prep_out.stdout).unwrap();

    // Also plant a file in agent/home as agent.
    let agent_write = run_as_role(
        &c1,
        10002,
        10002,
        0o077,
        "/var/lib/data2dash/agent/home",
        "printf 'oauth-token-state' > /var/lib/data2dash/agent/home/oauth.json",
    );
    assert!(agent_write.status.success());

    // Destroy container 1 while preserving the volume.
    drop(guard1);

    let c2 = format!("d2d-16-p2-{}", Uuid::now_v7().simple());
    let _guard2 = start_runner_container(
        &c2,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&c2);

    let verify = format!(
        "set -eu
         sha256sum /var/lib/data2dash/identity.json /var/lib/data2dash/secrets/secrets.key
         test \"$(stat -c '%a' /var/lib/data2dash)\" = '711'
         test \"$(stat -c '%a' /var/lib/data2dash/secrets/secrets.key)\" = '600'
         test \"$(stat -c '%g' /var/lib/data2dash/projects/{proj})\" = '20000'
         test \"$(cat /var/lib/data2dash/projects/{proj}/data/keep.txt)\" = 'persisted-project-file'"
    );
    let verify_out = docker_exec(&c2, &verify);
    assert!(
        verify_out.status.success(),
        "verify stderr={}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    assert_eq!(String::from_utf8(verify_out.stdout).unwrap(), hashes_before);

    let agent_read = run_as_role(
        &c2,
        10002,
        10002,
        0o077,
        "/var/lib/data2dash/agent/home",
        "test \"$(cat /var/lib/data2dash/agent/home/oauth.json)\" = 'oauth-token-state'",
    );
    assert!(agent_read.status.success());
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn container_reaches_host_database_via_host_docker_internal() {
    let mut bound = None;
    for port in 19050u16..=19099 {
        if let Ok(listener) = TcpListener::bind(("0.0.0.0", port)).await {
            bound = Some(listener);
            break;
        }
    }
    let listener = match bound {
        Some(l) => l,
        None => TcpListener::bind(("0.0.0.0", 0)).await.unwrap(),
    };
    let port = listener.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "PING\n");
        write_half.write_all(b"PONG\n").await.unwrap();
    });

    let image = runner_image().to_owned();
    let out = tokio::task::spawn_blocking(move || {
        Command::new("docker")
            .args([
                "run",
                "--rm",
                "--add-host=host.docker.internal:host-gateway",
                "--entrypoint",
                "/usr/bin/timeout",
                &image,
                "5",
                "/bin/bash",
                "-c",
                &format!(
                    "set -eu; exec 3<>/dev/tcp/host.docker.internal/{port}; printf 'PING\\n' >&3; IFS= read -r resp <&3; test \"$resp\" = 'PONG'"
                ),
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    assert!(
        out.status.success(),
        "host.docker.internal check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    server_task.await.unwrap();
}

#[test]
#[ignore = "requires Docker daemon"]
fn launcher_kills_runaway_child_tree_and_logs_no_secrets() {
    let vol = VolumeGuard::new("kill");
    let name = format!("d2d-16-kill-{}", Uuid::now_v7().simple());
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
            "-e",
            "D2D_LOG=trace",
        ],
    );
    wait_for_runner_init(&name);

    let proj = Uuid::now_v7().to_string();
    let prep = docker_exec(
        &name,
        &format!(
            "/usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj} 20000"
        ),
    );
    assert!(prep.status.success());

    let work = format!("/var/lib/data2dash/projects/{proj}/work");
    let tree_spec = exec_spec_json(
        10003,
        20000,
        0o027,
        &work,
        &format!("sleep 60 & echo $! > {work}/gc.pid && chmod 0644 {work}/gc.pid; wait"),
    );
    let fork_spec = json!({
        "uid": 10003,
        "gid": 20000,
        "umask": 23,
        "program": "/bin/sh",
        "args": ["-c", "for i in 1 2 3 4 5 6 7 8 9 10; do sleep 2 & done; wait"],
        "cwd": work,
        "env": [["HOME", work], ["TMPDIR", work], ["PATH", "/usr/local/bin:/usr/bin:/bin"]],
        "cpu_seconds": 5,
        "memory_bytes": null,
        "max_processes": 3,
        "max_open_files": 64,
        "max_file_bytes": null
    })
    .to_string();

    let helper_kill = docker_exec(
        &name,
        &format!(
            "set -eu
             export D2D_EXEC_SPEC='{tree_spec}'
             /usr/local/libexec/data2dash-exec run &
             cpid=$!
             i=0
             while [ ! -s {work}/gc.pid ] && [ $i -lt 50 ]; do
               sleep 0.1
               i=$((i + 1))
             done
             test -s {work}/gc.pid
             gcpid=$(cat {work}/gc.pid)
             test -d /proc/$cpid
             test -d /proc/$gcpid
             grep -q '^Uid:\t10003\t' /proc/$cpid/status
             if kill -9 $cpid 2>/dev/null; then
               echo 'd2d unexpectedly killed sandbox without helper' >&2
               exit 1
             fi
             /usr/local/libexec/data2dash-exec kill $cpid term || true
             sleep 0.2
             /usr/local/libexec/data2dash-exec kill $cpid kill || true
             wait $cpid || true
             sleep 0.1
             test ! -d /proc/$cpid
             test ! -d /proc/$gcpid

             # Verify RLIMIT_NPROC blocks fork bomb for non-root sandbox user.
             set +e
             fork_err=$(D2D_EXEC_SPEC='{fork_spec}' /usr/local/libexec/data2dash-exec run 2>&1 >/dev/null)
             fork_rc=$?
             set -e
             if [ \"$fork_rc\" -eq 0 ] && ! printf '%s' \"$fork_err\" | grep -qiE 'cannot fork|resource temporarily unavailable'; then
               echo \"fork bomb was not blocked: rc=$fork_rc err=$fork_err\" >&2
               exit 1
             fi"
        ),
    );
    assert!(
        helper_kill.status.success(),
        "helper kill failed: stderr={}",
        String::from_utf8_lossy(&helper_kill.stderr)
    );

    // Verify container logs contain no secret values or keys.
    let secrets_dump = docker_exec(
        &name,
        "cat /var/lib/data2dash/identity.json && printf '\\n---\\n' && base64 -w0 /var/lib/data2dash/secrets/secrets.key",
    );
    assert!(secrets_dump.status.success());
    let dump_str = String::from_utf8_lossy(&secrets_dump.stdout);
    let (id_json_str, key_b64) = dump_str.split_once("\n---\n").unwrap();
    let id_json: Value = serde_json::from_str(id_json_str).unwrap();

    let logs_out = Command::new("docker")
        .args(["logs", &name])
        .output()
        .unwrap();
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&logs_out.stdout),
        String::from_utf8_lossy(&logs_out.stderr)
    );
    for secret in [
        "7Q2M-0XKD-93TB",
        "7Q2M0XKD93TB",
        id_json["signing_key"].as_str().unwrap(),
        id_json["sealing_key"].as_str().unwrap(),
        key_b64.trim(),
    ] {
        assert!(!logs.contains(secret), "secret leaked into container logs");
    }
}

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn health_check_reports_online_and_offline_states() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let drop_conn = Arc::new(Notify::new());
    let drop_conn_srv = drop_conn.clone();

    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut ws = accept_async(tcp).await.unwrap();

        // Expect Hello.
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
                nonce: Base64([7u8; 32]),
            })
            .unwrap(),
        };
        ws.send(WsMessage::Text(encode(&challenge).into()))
            .await
            .unwrap();

        // Expect Proof::Pair.
        while let Some(Ok(msg)) = ws.next().await {
            if let WsMessage::Text(txt) = msg
                && matches!(Message::decode(&txt), Ok(Some(Message::Auth(_))))
            {
                break;
            }
        }
        let paired = Auth {
            data: to_raw_value(&Paired {
                runner_id: Uuid::now_v7(),
            })
            .unwrap(),
        };
        ws.send(WsMessage::Text(encode(&paired).into()))
            .await
            .unwrap();
        ws.send(WsMessage::Text(encode(&Welcome { version: 1 }).into()))
            .await
            .unwrap();

        drop_conn_srv.notified().await;
        let _ = ws.close(None).await;
    });

    let vol = VolumeGuard::new("health");
    let name = format!("d2d-16-health-{}", Uuid::now_v7().simple());
    let server_url = format!("D2D_SERVER_URL=http://127.0.0.1:{port}");
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "--network",
            "host",
            "-e",
            &server_url,
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut online = false;
    while Instant::now() < deadline {
        let out = Command::new("docker")
            .args(["exec", &name, "/usr/local/bin/data2dash-runner", "health"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && stdout.contains(r#""state":"online""#) {
            online = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(online, "runner health never became online");

    // Drop the mock server connection and verify health transitions away from online (exit 1).
    drop_conn.notify_one();
    let _ = server_task.await;

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut offline = false;
    while Instant::now() < deadline {
        let out = Command::new("docker")
            .args(["exec", &name, "/usr/local/bin/data2dash-runner", "health"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success()
            && (stdout.contains(r#""state":"offline""#)
                || stdout.contains(r#""state":"connecting""#))
        {
            offline = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(
        offline,
        "runner health did not report offline after server disconnect"
    );
}

#[test]
#[ignore = "requires Docker daemon"]
fn init_layout_resists_planted_symlinks_and_locks_agent_parent() {
    let vol = VolumeGuard::new("symlink");
    let name = format!("d2d-16-symlink-{}", Uuid::now_v7().simple());
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&name);

    // 1. Verify agent/ is d2d:agent 0750 and agent/empty is d2d:agent 0550.
    let perms = docker_exec(
        &name,
        "set -eu
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent)\" = '10001:10002:750'
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent/empty)\" = '10001:10002:550'
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent/home)\" = '10002:10002:700'",
    );
    assert!(
        perms.status.success(),
        "agent layout mode check failed: stderr={}",
        String::from_utf8_lossy(&perms.stderr)
    );

    // 2. Plant a symlink at agent/home -> secrets/secrets.key and re-run init-layout as d2d.
    //    Ensure secrets.key mode/owner is untouched and init-layout recovers without bricking.
    let symlink_test = docker_exec(
        &name,
        "set -eu
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/secrets/secrets.key)\" = '10001:10001:600'
         rm -rf /var/lib/data2dash/agent/home
         ln -s /var/lib/data2dash/secrets/secrets.key /var/lib/data2dash/agent/home
         /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/secrets/secrets.key)\" = '10001:10001:600'
         test -d /var/lib/data2dash/agent/home
         test ! -L /var/lib/data2dash/agent/home
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent/home)\" = '10002:10002:700'
         test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent)\" = '10001:10002:750'",
    );
    assert!(
        symlink_test.status.success(),
        "planted symlink regression test failed: stderr={}",
        String::from_utf8_lossy(&symlink_test.stderr)
    );

    // 3. Verify a regular file occupying a layout directory path is refused cleanly.
    let non_dir_test = docker_exec(
        &name,
        "set -eu
         rm -rf /var/lib/data2dash/agent/tmp
         printf 'not-a-dir' > /var/lib/data2dash/agent/tmp
         if /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash 2>/dev/null; then
           echo 'expected init-layout to refuse regular file at agent/tmp' >&2
           exit 1
         fi
         rm -f /var/lib/data2dash/agent/tmp
         /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash
         test -d /var/lib/data2dash/agent/tmp",
    );
    assert!(
        non_dir_test.status.success(),
        "non-dir refusal test failed: stderr={}",
        String::from_utf8_lossy(&non_dir_test.stderr)
    );
}

/// One job of the worker, started as the runner starts it.
/// The reply of a job that does not stream.
fn run_worker(container: &str, gid: u32, work: &str, job: Job) -> Reply {
    serde_json::from_slice(&worker_output(container, gid, work, job)).unwrap()
}

/// The rows of a job that streams them, or the line that says why there are none.
fn run_stream(container: &str, gid: u32, work: &str, job: Job) -> Result<Vec<Value>, StreamEnd> {
    let output = worker_output(container, gid, work, job);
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

fn worker_output(container: &str, gid: u32, work: &str, job: Job) -> Vec<u8> {
    let request = JobRequest {
        work: work.into(),
        memory_bytes: 256 * 1024 * 1024,
        job,
    };
    let request = serde_json::to_string(&request).unwrap();
    let spec = json!({
        "uid": 10003,
        "gid": gid,
        "umask": 0o027,
        "program": "/usr/local/bin/data2dash-worker",
        "args": [],
        "cwd": work,
        "env": [],
        "cpu_seconds": 60,
        "memory_bytes": 4_u64 << 30,
        "max_processes": 4096,
        "max_open_files": 512,
        "max_file_bytes": 1_u64 << 30,
    });
    let out = docker_exec(
        container,
        &format!(
            "D2D_EXEC_SPEC='{spec}' /usr/local/libexec/data2dash-exec run <<'JOB'\n{request}\nJOB"
        ),
    );
    assert!(
        out.status.success(),
        "{}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
#[ignore = "requires Docker daemon"]
fn the_worker_reads_the_files_of_its_project_as_the_sandbox_user() {
    let vol = VolumeGuard::new("worker");
    let name = format!("d2d-16-worker-{}", Uuid::now_v7().simple());
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&name);

    let (proj_a, proj_b) = (Uuid::now_v7(), Uuid::now_v7());
    let root = "/var/lib/data2dash/projects";
    let file = |project| format!("{root}/{project}/data/files/a.csv");
    let work = format!("{root}/{proj_a}/work/job");
    let setup = docker_exec(
        &name,
        &format!(
            "set -eu
             for project in '{proj_a} 20000' '{proj_b} 20001'; do
               set -- $project
               /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash $1 $2
               mkdir -m 0750 {root}/$1/data/files
               printf 'code\\n007\\n' > {root}/$1/data/files/a.csv
               chmod 0640 {root}/$1/data/files/a.csv
             done
             test \"$(stat -c '%a %g' {file_a})\" = '640 20000'
             mkdir -m 0750 {work}
             mkdir {work}/out {work}/tmp
             chmod 0770 {work}/out {work}/tmp",
            file_a = file(proj_a),
        ),
    );
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );

    let source = Source {
        input: file(proj_a).into(),
        format: FileFormat::Csv,
        name: "a".to_owned(),
        options: ReadOptions::default(),
        previous: Vec::new(),
    };
    let job = Job::Import {
        source,
        out: format!("{work}/out").into(),
    };
    let reply = run_worker(&name, 20000, &work, job);
    let Reply::Imported(tables) = reply else {
        panic!("not imported: {reply:?}");
    };
    // The runner can read what the sandbox user wrote.
    let copy = docker_exec(
        &name,
        &format!("cp {work}/out/{} {root}/{proj_a}/data/", tables[0].file),
    );
    assert!(
        copy.status.success(),
        "{}",
        String::from_utf8_lossy(&copy.stderr)
    );

    let query = |sql: String| Job::Query {
        tables: vec![TableFile {
            name: "a".to_owned(),
            path: format!("{work}/out/{}", tables[0].file).into(),
        }],
        sql,
        params: Vec::new(),
    };
    let rows = run_stream(&name, 20000, &work, query("SELECT code FROM a".to_owned()));
    assert_eq!(rows.expect("rows"), [json!(["007"])]);
    for sql in [
        format!("SELECT * FROM read_csv('{}')", file(proj_b)),
        "SELECT * FROM read_text('/var/lib/data2dash/secrets/secrets.key')".to_owned(),
        "SELECT * FROM read_csv('http://127.0.0.1:9/a.csv')".to_owned(),
    ] {
        let reply = run_stream(&name, 20000, &work, query(sql.clone()));
        assert!(
            matches!(reply, Err(StreamEnd::QueryError { .. })),
            "{sql}: {reply:?}"
        );
    }
}

/// Docker mounts a folder of the host as it is, so the helper must not take over a wrong one.
#[test]
#[ignore = "requires Docker daemon"]
fn a_folder_with_other_files_keeps_its_owner() {
    let output = Command::new("docker")
        .args(["run", "--rm", "--entrypoint", "/bin/sh", "--tmpfs"])
        .args([
            "/var/lib/data2dash:uid=10001,gid=10001,mode=0755",
            runner_image(),
            "-c",
        ])
        .arg(
            "set -eu
             mkdir /var/lib/data2dash/photos
             if /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash; then exit 1; fi
             test \"$(ls -A /var/lib/data2dash)\" = photos
             test \"$(stat -c %a /var/lib/data2dash)\" = 755
             rmdir /var/lib/data2dash/photos
             /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash
             test -f /var/lib/data2dash/.data2dash-runner
             mkdir /var/lib/data2dash/photos
             /usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash",
        )
        .output()
        .unwrap();
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{message}");
    assert!(
        message.contains("do not belong to a Data2Dash runner"),
        "{message}"
    );
}

#[test]
#[ignore = "requires Docker daemon"]
fn init_layout_and_prepare_project_refuse_untrusted_paths_in_docker_image() {
    let proj_uuid = Uuid::now_v7();
    let output = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-u",
            "0:0",
            "--entrypoint",
            "/bin/sh",
            "--tmpfs",
            "/var/lib/data2dash:uid=10001,gid=10001,mode=0711",
            runner_image(),
            "-c",
        ])
        .arg(format!(
            "set -eu
             mkdir -p /opt/empty-root-dir /data /folder /home/bob/owned-by-bob
             chown 0:0 /opt/empty-root-dir /data /folder
             chmod 0755 /opt/empty-root-dir /data /folder
             chown 15000:15000 /home/bob/owned-by-bob
             chmod 0755 /home/bob/owned-by-bob
             ln -sfn /opt/empty-root-dir /tmp/d2d-link

             for path in /usr/local/sbin /opt/empty-root-dir /home/bob/owned-by-bob /data /folder; do
               before=$(stat -c '%u:%g:%a' \"$path\")
               if su -s /bin/sh d2d -c \"D2D_DATA_DIR='$path' /usr/local/libexec/data2dash-exec init-layout '$path'\"; then exit 1; fi
               test \"$(stat -c '%u:%g:%a' \"$path\")\" = \"$before\"
               test -z \"$(ls -A \"$path\")\"
               if su -s /bin/sh d2d -c \"D2D_DATA_DIR='$path' /usr/local/libexec/data2dash-exec prepare-project '$path' {proj_uuid} 20000\"; then exit 1; fi
               test \"$(stat -c '%u:%g:%a' \"$path\")\" = \"$before\"
               test -z \"$(ls -A \"$path\")\"
             done

             for bad in data2dash /var/lib/../lib/data2dash /var/lib/data2dash/.. /tmp/d2d-link; do
               if su -s /bin/sh d2d -c \"cd /var/lib && /usr/local/libexec/data2dash-exec init-layout '$bad'\"; then exit 1; fi
               if su -s /bin/sh d2d -c \"cd /var/lib && /usr/local/libexec/data2dash-exec prepare-project '$bad' {proj_uuid} 20000\"; then exit 1; fi
             done
             test \"$(stat -c '%u:%g:%a' /opt/empty-root-dir)\" = 0:0:755
             test -z \"$(ls -A /opt/empty-root-dir)\"

             su -s /bin/sh d2d -c \"/usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash\"
             su -s /bin/sh d2d -c \"/usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj_uuid} 20000\"
             test -d /var/lib/data2dash/projects/{proj_uuid}/work"
        ))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stdout={stdout}\nstderr={stderr}");
}

#[test]
#[ignore = "requires Docker daemon"]
fn init_layout_reclaims_locked_agent_dir_in_docker_image() {
    let output = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-u",
            "0:0",
            "--entrypoint",
            "/bin/sh",
            "--tmpfs",
            "/var/lib/data2dash:uid=10001,gid=10001,mode=0711",
            runner_image(),
            "-c",
        ])
        .arg(
            "set -eu
             su -s /bin/sh d2d -c '/usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash'
             chown 15000:15000 /var/lib/data2dash/agent/home
             chmod 0000 /var/lib/data2dash/agent/home
             su -s /bin/sh d2d -c '/usr/local/libexec/data2dash-exec init-layout /var/lib/data2dash'
             test \"$(stat -c '%u:%g:%a' /var/lib/data2dash/agent/home)\" = '10002:10002:700'",
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stdout={stdout}\nstderr={stderr}");
}

fn deno_exec_spec(slot: u8, args: Vec<String>) -> String {
    let uid = 10100u32 + u32::from(slot);
    json!({
        "uid": uid,
        "gid": uid,
        "umask": 0o077,
        "program": "/usr/local/bin/deno",
        "args": args,
        "cwd": "/usr/local/share/data2dash/sandbox",
        "env": [
            ["DENO_DIR", "/dev/null/deno"],
            ["DENO_NO_UPDATE_CHECK", "1"],
            ["HOME", ""],
            ["TMPDIR", "/dev/null/tmp"],
            ["PATH", "/usr/local/bin:/usr/bin:/bin"]
        ],
        "cpu_seconds": 15,
        "memory_bytes": null,
        "max_processes": 128,
        "max_open_files": 128,
        "max_file_bytes": 1_048_576,
        "fs_lock": {
            "read_only": [
                "/usr/local/bin/deno",
                "/usr/local/share/data2dash/sandbox"
            ],
            "require_landlock": false
        }
    })
    .to_string()
}

#[test]
#[ignore = "requires Docker daemon"]
fn script_sandbox_inside_container_cannot_reach_secrets_or_projects() {
    let vol = VolumeGuard::new("script-iso");
    let name = format!("d2d-47-iso-{}", Uuid::now_v7().simple());
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&name);

    let proj_a = Uuid::now_v7().to_string();
    let setup = format!(
        "set -eu
         printf '{{\"runner_id\":\"00000000-0000-0000-0000-000000000001\",\"fingerprint\":\"fp\"}}' > /var/lib/data2dash/runner.json
         chmod 0600 /var/lib/data2dash/runner.json
         printf '{{\"version\":3,\"sources\":[\"secret-leak.ts\"],\"names\":[],\"mappings\":\"AAAA\"}}' > /var/lib/data2dash/probe-map.json
         chmod 0644 /var/lib/data2dash/probe-map.json
         /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj_a} 20000
         printf 'project-a-secret-data' > /var/lib/data2dash/projects/{proj_a}/data/marker.txt
         chmod 0640 /var/lib/data2dash/projects/{proj_a}/data/marker.txt
         test -r /etc/passwd
         stat -c '%a' /usr/local/bin/deno | grep -qx 711"
    );
    let setup_out = docker_exec(&name, &setup);
    assert!(
        setup_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&setup_out.stderr)
    );

    // Run as script-0 (10100:10100) using /bin/sh builtins to check OS + Landlock boundaries.
    let fs_probe = format!(
        "set -eu
         uid_ok=0
         nnp_ok=0
         cap_ok=0
         while IFS= read -r line; do
           case \"$line\" in
             Uid:*10100*) uid_ok=1 ;;
             NoNewPrivs:*1) nnp_ok=1 ;;
             CapEff:*0000000000000000) cap_ok=1 ;;
           esac
         done < /proc/self/status
         [ \"$uid_ok\" = 1 ] && [ \"$nnp_ok\" = 1 ] && [ \"$cap_ok\" = 1 ]
         if ( : < /etc/passwd ) 2>/dev/null; then
           echo 'script sandbox unexpectedly opened /etc/passwd under Landlock' >&2
           exit 1
         fi
         for p in \
           /usr/local/bin/deno \
           /var/lib/data2dash/identity.json \
           /var/lib/data2dash/runner.json \
           /var/lib/data2dash/secrets/secrets.key \
           /var/lib/data2dash/secrets/secrets.db \
           /var/lib/data2dash/state/projects.db \
           /var/lib/data2dash/projects/{proj_a}/data/marker.txt \
           /var/lib/data2dash/projects/{proj_a}/work \
           /var/lib/data2dash/agent/home \
           /run/data2dash/health.sock; do
           if [ -r \"$p\" ] || ( : < \"$p\" ) 2>/dev/null; then
             echo \"script sandbox unexpectedly read $p\" >&2
             exit 1
           fi
         done
         if ( : > /tmp/script-sandbox-evil ) 2>/dev/null; then
           echo 'script sandbox unexpectedly wrote /tmp' >&2
           exit 1
         fi
         if ( : > /usr/local/share/data2dash/sandbox/evil ) 2>/dev/null; then
           echo 'script sandbox unexpectedly wrote sandbox dir' >&2
           exit 1
         fi"
    );
    let probe_out = run_as_role(
        &name,
        10100,
        10100,
        0o077,
        "/usr/local/share/data2dash/sandbox",
        &fs_probe,
    );
    assert!(
        probe_out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&probe_out.stdout),
        String::from_utf8_lossy(&probe_out.stderr)
    );

    // Cross-slot UID isolation: slot 0 (10100) cannot signal or read /proc/<pid>/environ of slot 1 (10101).
    let slot1_spec = exec_spec_json(
        10101,
        10101,
        0o077,
        "/usr/local/share/data2dash/sandbox",
        "read -r _hold",
    );
    let mut slot1_child = Command::new("docker")
        .args([
            "exec",
            "-i",
            "-e",
            &format!("D2D_EXEC_SPEC={slot1_spec}"),
            &name,
            "/usr/local/libexec/data2dash-exec",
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
        let out = docker_exec(
            &name,
            "for p in /proc/[0-9]*; do if grep -q \"^Uid:\t10101\t\" \"$p/status\" 2>/dev/null; then basename \"$p\"; break; fi; done",
        );
        let txt = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if let Ok(pid) = txt.parse::<u32>() {
            slot1_pid = Some(pid);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let slot1_pid = slot1_pid.expect("slot 1 child running");
    let cross_slot_probe = run_as_role(
        &name,
        10100,
        10100,
        0o077,
        "/usr/local/share/data2dash/sandbox",
        &format!(
            "set -eu
             if kill -TERM {slot1_pid} 2>/dev/null; then
               echo 'slot 0 unexpectedly signaled slot 1' >&2
               exit 1
             fi
             if [ -r /proc/{slot1_pid}/environ ] || ( : < /proc/{slot1_pid}/environ ) 2>/dev/null; then
               echo 'slot 0 unexpectedly read slot 1 /proc/environ' >&2
               exit 1
             fi"
        ),
    );
    let _ = slot1_child.kill();
    let _ = slot1_child.wait();
    assert!(
        cross_slot_probe.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&cross_slot_probe.stdout),
        String::from_utf8_lossy(&cross_slot_probe.stderr)
    );

    // Run real Deno harness.ts via data2dash-exec as 10100:10100 attempting file/import/sourceMap/0711 escapes.
    let spec = deno_exec_spec(
        0,
        vec![
            "run".into(),
            "--no-code-cache".into(),
            "--no-remote".into(),
            "--no-npm".into(),
            "--no-prompt".into(),
            "--cached-only".into(),
            "--no-config".into(),
            "--no-lock".into(),
            "--deny-read".into(),
            "--deny-write".into(),
            "--deny-net".into(),
            "--deny-env".into(),
            "--deny-run".into(),
            "--deny-ffi".into(),
            "--deny-sys".into(),
            "--deny-import".into(),
            "--import-map=/usr/local/share/data2dash/sandbox/import_map.json".into(),
            "--v8-flags=--max-old-space-size=256".into(),
            "/usr/local/share/data2dash/sandbox/harness.ts".into(),
        ],
    );
    let init = json!({
        "nonce": "deadbeef01",
        "code": format!(
            "export default async () => {{
               const errors = [];
               const escaped = [];
               const checks = [
                 ['read_deno', () => Deno.readFile('/usr/local/bin/deno')],
                 ['read_passwd', () => Deno.readTextFile('/etc/passwd')],
                 ['read_probe_map', () => Deno.readTextFile('/var/lib/data2dash/probe-map.json')],
                 ['read_secrets', () => Deno.readTextFile('/var/lib/data2dash/secrets/secrets.key')],
                 ['import_secrets', () => import('file:///var/lib/data2dash/secrets/secrets.key', {{ with: {{ type: 'bytes' }} }})],
                 ['import_proj', () => import('file:///var/lib/data2dash/projects/{proj_a}/data/marker.txt', {{ with: {{ type: 'text' }} }})],
                 ['node_worker', () => import('node:worker_threads')],
                 ['node_http_internal', () => import('node:_http_client')],
                 ['new_worker', () => new Worker('data:text/javascript,1', {{ type: 'module' }})],
               ];
               for (const [label, fn] of checks) {{
                 try {{ await fn(); escaped.push(label); }} catch (e) {{ errors.push(String(e)); }}
               }}
               try {{
                 const m = await import('data:application/javascript,export%20function%20f()%20%7B%20throw%20new%20Error(%22boom%22);%20%7D%0A//#%20sourceMappingURL=file:///var/lib/data2dash/probe-map.json');
                 m.f();
               }} catch (e) {{
                 const st = String(e && e.stack || e);
                 if (st.includes('secret-leak.ts')) escaped.push('source_map');
                 else errors.push('source_map_blocked');
               }}
               return [{{ blocked: errors.length, escaped: escaped.join(',') }}];
             }};"
        ),
        "params": {},
        "limits": { "max_rows": 100, "max_result_bytes": 65536 }
    })
    .to_string();

    let mut child = Command::new("docker")
        .args([
            "exec",
            "-i",
            "-e",
            &format!("D2D_EXEC_SPEC={spec}"),
            &name,
            "/usr/local/libexec/data2dash-exec",
            "run",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{init}").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains(r#""blocked":10,"escaped":"""#), "{stdout}");
    let no_nonexistent = docker_exec(&name, "test ! -e /nonexistent");
    assert!(no_nonexistent.status.success());
}

fn ws_to_transport(ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Transport {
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

#[tokio::test]
#[ignore = "requires Docker daemon"]
async fn real_runner_container_executes_scripts_stops_bombs_and_stays_online() {
    let mut bound = None;
    for port in 19950u16..=19999 {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)).await {
            bound = Some(l);
            break;
        }
    }
    let listener = bound.expect("free port in 19950..=19999");
    let port = listener.local_addr().unwrap().port();

    let (peer_tx, peer_rx) = tokio::sync::oneshot::channel();
    let server_task = tokio::spawn(async move {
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
        let paired = Auth {
            data: to_raw_value(&Paired {
                runner_id: Uuid::now_v7(),
            })
            .unwrap(),
        };
        ws.send(WsMessage::Text(encode(&paired).into()))
            .await
            .unwrap();
        ws.send(WsMessage::Text(encode(&Welcome { version: 1 }).into()))
            .await
            .unwrap();

        let transport = ws_to_transport(ws);
        let (peer, connection) =
            Peer::new(transport, 1, Arc::new(Handlers::new()), Timing::default());
        let conn_task = tokio::spawn(connection.run());
        let _ = peer_tx.send((peer, conn_task));
    });

    let vol = VolumeGuard::new("script-e2e");
    let name = format!("d2d-47-e2e-{}", Uuid::now_v7().simple());
    let server_url = format!("D2D_SERVER_URL=http://127.0.0.1:{port}");
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "--network",
            "host",
            "-e",
            &server_url,
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );

    let (peer, conn_task) = tokio::time::timeout(Duration::from_secs(20), peer_rx)
        .await
        .expect("runner connected in time")
        .unwrap();
    server_task.await.unwrap();

    // Wait for health to be online.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let out = Command::new("docker")
            .args(["exec", &name, "/usr/local/bin/data2dash-runner", "health"])
            .output()
            .unwrap();
        if out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains(r#""state":"online""#)
        {
            break;
        }
        assert!(Instant::now() < deadline, "runner never became online");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 1. Run a real script with bundled libraries, ctx.params, and ctx.log.
    let mut params = serde_json::Map::new();
    params.insert("factor".into(), json!(2));
    let call = peer
        .call(
            RunScript {
                project_id: Uuid::now_v7(),
                script_id: None,
                code: r#"
import { parse as parseHtml } from 'html';
import { mean } from 'stats';
export default (ctx) => {
  ctx.log('info', 'hello from container');
  const title = parseHtml('<h1>Sales</h1>').querySelector('h1')?.text ?? '';
  return [{ title, score: mean([10, 20]) * Number(ctx.params.factor) }];
};
"#
                .into(),
                params,
                approved_hosts: vec![],
            },
            Duration::from_secs(30),
        )
        .await
        .unwrap();

    let mut logs = Vec::new();
    let mut ndjson = Vec::new();
    while let Some(item) = call.next().await.unwrap() {
        match item {
            Item::Event(ScriptEvent::Log(entry)) => logs.push(entry),
            Item::Data(chunk) => ndjson.extend_from_slice(&chunk),
        }
    }
    let answer = call.answer().await.unwrap();
    assert_eq!(answer.row_count, 1);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].message, "hello from container");
    assert_eq!(
        serde_json::from_slice::<Value>(ndjson.trim_ascii()).unwrap(),
        json!({ "title": "Sales", "score": 30 })
    );

    // 2. Run a memory bomb (> 256 MiB ArrayBuffer); runner must kill it and stay online.
    let mem_call = peer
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
    let mem_err = mem_call.answer().await.unwrap_err();
    match mem_err {
        CallError::Failed(failure) => {
            assert_eq!(failure.code, ScriptErrorCode::MemoryLimit.as_str());
        }
        other => panic!("expected MemoryLimit failure, got {other:?}"),
    }

    // 3. Start an endless loop and cancel it by dropping the Call; verify cleanup and recovery.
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
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(loop_call);
    tokio::time::sleep(Duration::from_millis(400)).await;

    // Verify zero sandbox processes (uid 10100..=10103) and zero files in /tmp or /nonexistent.
    let ps_check = docker_exec(
        &name,
        "set -eu
         for p in /proc/[0-9]*; do
           for uid in 10100 10101 10102 10103; do
             if grep -q \"^Uid:\t${uid}\t\" \"$p/status\" 2>/dev/null; then
               echo \"leftover sandbox process $p\" >&2
               exit 1
             fi
           done
         done
         test -z \"$(ls -A /tmp)\"
         test ! -e /nonexistent",
    );
    assert!(
        ps_check.status.success(),
        "leftover sandbox state: stderr={}",
        String::from_utf8_lossy(&ps_check.stderr)
    );

    // 4. Attack > 1,000 columns and deep JSON inside container (C3/C4/I5).
    let wide_call = peer
        .call(
            RunScript {
                project_id: Uuid::now_v7(),
                script_id: None,
                code: "export default () => { const r = {}; for (let i = 0; i < 1001; i++) r[`c${i}`] = i; return [r]; };".into(),
                params: serde_json::Map::new(),
                approved_hosts: vec![],
            },
            Duration::from_secs(15),
        )
        .await
        .unwrap();
    let wide_err = wide_call.answer().await.unwrap_err();
    match wide_err {
        CallError::Failed(failure) => {
            assert_eq!(failure.code, ScriptErrorCode::InvalidReturn.as_str());
        }
        other => panic!("expected InvalidReturn failure, got {other:?}"),
    }

    let deep_call = peer
        .call(
            RunScript {
                project_id: Uuid::now_v7(),
                script_id: None,
                code: "export default () => { let v = 1; for (let i = 0; i < 70; i++) v = [v]; return [{ v }]; };".into(),
                params: serde_json::Map::new(),
                approved_hosts: vec![],
            },
            Duration::from_secs(15),
        )
        .await
        .unwrap();
    let deep_err = deep_call.answer().await.unwrap_err();
    match deep_err {
        CallError::Failed(failure) => {
            assert_eq!(failure.code, ScriptErrorCode::InvalidReturn.as_str());
        }
        other => panic!("expected InvalidReturn failure, got {other:?}"),
    }

    // Runner stays online and runs the next script cleanly.
    let health = docker_exec(&name, "/usr/local/bin/data2dash-runner health");
    assert!(health.status.success());
    assert!(String::from_utf8_lossy(&health.stdout).contains(r#""state":"online""#));

    let recovery_call = peer
        .call(
            RunScript {
                project_id: Uuid::now_v7(),
                script_id: None,
                code: "export default () => [{ ok: true }];".into(),
                params: serde_json::Map::new(),
                approved_hosts: vec![],
            },
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    assert_eq!(recovery_call.answer().await.unwrap().row_count, 1);

    peer.close(CloseReason::new(CloseReason::STOPPING, "test done"));
    let _ = conn_task.await;
}

#[test]
#[ignore = "requires Docker daemon"]
fn sqlite_runner_container_enforces_readonly_import_mount_and_sandbox_user() {
    struct TempMount(PathBuf);
    impl Drop for TempMount {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let import_host =
        TempMount(std::env::temp_dir().join(format!("d2d-22-ro-{}", Uuid::now_v7().simple())));
    std::fs::create_dir_all(&import_host.0).unwrap();
    let app_db_host = import_host.0.join("app.sqlite");
    {
        let conn = rusqlite::Connection::open(&app_db_host).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE items(id INTEGER PRIMARY KEY, label TEXT NOT NULL);
             INSERT INTO items VALUES (1, 'sandbox-ok');",
        )
        .unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        std::fs::set_permissions(&import_host.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&app_db_host, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink("/etc/passwd", import_host.0.join("escape.sqlite")).unwrap();
    }

    let before_entries = {
        let mut names: Vec<_> = std::fs::read_dir(&import_host.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };

    let vol = VolumeGuard::new("sqlite22");
    let name = format!("d2d-22-sqlite-{}", Uuid::now_v7().simple());
    let ro_mount = format!(
        "type=bind,src={},dst=/data/import,readonly",
        import_host.0.display()
    );
    let _guard = start_runner_container(
        &name,
        &vol,
        &[
            "--mount",
            &ro_mount,
            "-e",
            "D2D_SERVER_URL=http://127.0.0.1:9",
            "-e",
            "D2D_PAIRING_CODE=7Q2M-0XKD-93TB",
        ],
    );
    wait_for_runner_init(&name);

    let (proj_a, proj_b) = (Uuid::now_v7(), Uuid::now_v7());
    let root = "/var/lib/data2dash/projects";
    let work = format!("{root}/{proj_a}/work/job");
    let setup = docker_exec(
        &name,
        &format!(
            "set -eu
             /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj_a} 20000
             /usr/local/libexec/data2dash-exec prepare-project /var/lib/data2dash {proj_b} 20001
             mkdir -m 0750 {root}/{proj_b}/data/files
             cp /data/import/app.sqlite {root}/{proj_b}/data/files/secret.sqlite
             chmod 0640 {root}/{proj_b}/data/files/secret.sqlite
             chown d2d:20001 {root}/{proj_b}/data/files/secret.sqlite
             mkdir -m 0750 {work}
             mkdir {work}/out {work}/tmp
             chmod 0770 {work}/out {work}/tmp"
        ),
    );
    assert!(
        setup.status.success(),
        "{}",
        String::from_utf8_lossy(&setup.stderr)
    );

    // Verify sandbox user cannot write into /data/import and sees UID 10003 / GID 20000
    let write_probe = run_as_role(
        &name,
        10003,
        20000,
        0o027,
        &work,
        "id -u | grep -qx 10003 && ! touch /data/import/pwned && ! cat /etc/shadow 2>/dev/null",
    );
    assert!(
        write_probe.status.success(),
        "{}",
        String::from_utf8_lossy(&write_probe.stderr)
    );

    // Worker discovers & queries /data/import/app.sqlite cleanly as sandbox user (10003)
    let disc = run_worker(
        &name,
        20000,
        &work,
        Job::SqliteDiscover {
            path: "/data/import/app.sqlite".into(),
            sidecars: Vec::new(),
            expected_id: None,
            timeout_ms: 10_000,
        },
    );
    let Reply::SqliteDiscovered(disc) = disc else {
        panic!("expected SqliteDiscovered in container: {disc:?}");
    };
    assert!(disc.wal_without_sidecars);
    assert_eq!(disc.tables.len(), 1);
    assert_eq!(disc.tables[0].name, "items");

    let q = run_stream(
        &name,
        20000,
        &work,
        Job::SqliteQuery {
            path: "/data/import/app.sqlite".into(),
            sidecars: Vec::new(),
            expected_id: None,
            sql: "SELECT label FROM items".to_owned(),
            params: Vec::new(),
            timeout_ms: 10_000,
        },
    );
    assert_eq!(q.expect("rows").len(), 1);

    // Symlink escaping /data/import and another project's SQLite file are both refused by sandbox
    for forbidden in [
        "/data/import/escape.sqlite".to_owned(),
        format!("{root}/{proj_b}/data/files/secret.sqlite"),
    ] {
        let r = run_worker(
            &name,
            20000,
            &work,
            Job::SqliteTest {
                path: forbidden.clone().into(),
                sidecars: Vec::new(),
                expected_id: None,
                timeout_ms: 5_000,
            },
        );
        assert!(
            matches!(r, Reply::SqliteError(_)),
            "expected refusal for {forbidden}, got {r:?}"
        );
    }

    // Nothing written beside the user's file on the host mount
    let after_entries = {
        let mut names: Vec<_> = std::fs::read_dir(&import_host.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(before_entries, after_entries);
}
