use std::{
    fs, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant as StdInstant},
};

use bytes::Bytes;
use data2dash_protocol::{
    scripts::{RunScript, ScriptColumn, ScriptErrorCode, ScriptEvent},
    sources::CanonicalType,
};
use data2dash_runner::{
    launcher::{Launcher, UserSwitch},
    layout::DataLayout,
    net::{DnsLookup, SafeFetcher},
    scripts::{
        QueryCall, QueryResult, SavedQueryExecutor, ScriptConfig, ScriptLimits, ScriptQueryError,
        ScriptRunner, UnavailableQueryExecutor, sanitize_user_message,
    },
};
use futures_util::future::BoxFuture;
use rcgen::{CertificateParams, KeyPair, SanType};
use rustls::ServerConfig;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("d2d-script-test-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}

fn sandbox_dir() -> PathBuf {
    repo_root().join("crates/runner/sandbox")
}

/// Resolves the Deno binary and fails loudly if missing so CI and local runs never skip silently.
fn deno_bin() -> PathBuf {
    if let Ok(val) = std::env::var("D2D_DENO_BIN")
        && !val.trim().is_empty()
    {
        let p = PathBuf::from(val);
        assert!(p.is_file(), "D2D_DENO_BIN does not exist: {}", p.display());
        return p;
    }

    let pinned = repo_root().join("target/test-programs/deno-2.9.10/deno");
    if pinned.is_file() {
        return pinned;
    }

    if let Ok(out) = Command::new("which").arg("deno").output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }

    let system = PathBuf::from("/usr/local/bin/deno");
    if system.is_file() {
        return system;
    }

    panic!(
        "deno binary is required for script_sandbox tests; install deno 2.9.10 or set D2D_DENO_BIN"
    );
}

fn test_limits() -> ScriptLimits {
    ScriptLimits {
        wall_time: Duration::from_secs(15),
        max_processes: 4096,
        ..ScriptLimits::default()
    }
}

fn make_runner_with_sandbox(
    dir: &TempDir,
    sandbox: PathBuf,
    limits: ScriptLimits,
    fetcher: Arc<SafeFetcher>,
    queries: Arc<dyn SavedQueryExecutor>,
) -> ScriptRunner {
    let layout_root = dir.0.join("runner_layout");
    fs::create_dir_all(&layout_root).unwrap();
    let layout = DataLayout::init(&layout_root, None).unwrap();
    let launcher = Launcher::new(layout, UserSwitch::CurrentUser);
    let config = ScriptConfig {
        deno_bin: deno_bin(),
        sandbox_dir: sandbox,
        limits,
        ..ScriptConfig::default()
    };
    ScriptRunner::new(launcher, config, fetcher, queries)
}

fn make_runner(
    dir: &TempDir,
    limits: ScriptLimits,
    fetcher: Arc<SafeFetcher>,
    queries: Arc<dyn SavedQueryExecutor>,
) -> ScriptRunner {
    make_runner_with_sandbox(dir, sandbox_dir(), limits, fetcher, queries)
}

fn make_hostile_sandbox(dir: &TempDir) -> PathBuf {
    let sbox = dir.0.join("hostile_sandbox");
    fs::create_dir_all(&sbox).unwrap();
    fs::write(sbox.join("import_map.json"), r#"{"imports":{}}"#).unwrap();
    fs::write(
        sbox.join("harness.ts"),
        r#"
const dec = new TextDecoder();
let buf = new Uint8Array(0);
const chunk = new Uint8Array(65536);
let initLine = "";
while (true) {
  const nl = buf.indexOf(10);
  if (nl !== -1) {
    initLine = dec.decode(buf.subarray(0, nl));
    break;
  }
  const n = await Deno.stdin.read(chunk);
  if (n === null) break;
  const m = new Uint8Array(buf.length + n);
  m.set(buf);
  m.set(chunk.subarray(0, n), buf.length);
  buf = m;
}
const init = JSON.parse(initLine);
const mod = await import("data:application/typescript;charset=utf-8," + encodeURIComponent(init.code));
await mod.default(init.nonce, Deno.stdin, Deno.stdout);
"#,
    )
    .unwrap();
    sbox
}

fn self_rss_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next().unwrap().parse().unwrap();
        }
    }
    0
}

async fn run_once(
    runner: &ScriptRunner,
    code: &str,
    approved_hosts: Vec<&str>,
    params: Map<String, Value>,
    cancel: CancellationToken,
) -> (
    Result<data2dash_protocol::scripts::RunScriptAnswer, data2dash_runner::scripts::ScriptError>,
    Vec<ScriptEvent>,
    Vec<Value>,
) {
    let (events_tx, mut events_rx) = mpsc::channel(1024);
    let (rows_tx, mut rows_rx) = mpsc::channel::<Bytes>(128);

    let events_task = tokio::spawn(async move {
        let mut out = Vec::new();
        while let Some(ev) = events_rx.recv().await {
            out.push(ev);
        }
        out
    });
    let rows_task = tokio::spawn(async move {
        let mut raw = Vec::new();
        while let Some(chunk) = rows_rx.recv().await {
            raw.extend_from_slice(&chunk);
        }
        let text = String::from_utf8(raw).unwrap();
        text.lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect::<Vec<_>>()
    });

    let req = RunScript {
        project_id: Uuid::now_v7(),
        script_id: None,
        code: code.to_owned(),
        params,
        approved_hosts: approved_hosts.into_iter().map(str::to_owned).collect(),
    };
    let res = runner.run(req, events_tx, rows_tx, cancel).await;
    let events = events_task.await.unwrap();
    let rows = rows_task.await.unwrap();
    (res, events, rows)
}

#[test]
fn committed_bundles_match_pinned_checksums_and_import_map_blocks_all_node_builtins() {
    let libs_dir = sandbox_dir().join("libs");
    let checksums = fs::read_to_string(libs_dir.join("checksums.sha256")).unwrap();
    let mut verified = 0usize;
    for line in checksums.lines().filter(|l| !l.trim().is_empty()) {
        let (expected_hex, file_name) = line.split_once("  ").unwrap();
        let bytes = fs::read(libs_dir.join(file_name)).unwrap();
        let digest = Sha256::digest(&bytes);
        let actual_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            actual_hex, expected_hex,
            "checksum mismatch for {file_name}"
        );
        verified += 1;
    }
    assert_eq!(verified, 4);

    // Compare import_map.json against Deno's live builtinModules list.
    let out = Command::new(deno_bin())
        .args([
            "eval",
            "--no-config",
            "--no-lock",
            "import { builtinModules } from 'node:module'; console.log(JSON.stringify(builtinModules));",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let builtins: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
    let import_map: Value =
        serde_json::from_str(&fs::read_to_string(sandbox_dir().join("import_map.json")).unwrap())
            .unwrap();
    let imports = import_map["imports"].as_object().unwrap();

    for name in builtins {
        let bare = name.strip_prefix("node:").unwrap_or(&name);
        assert_eq!(
            imports.get(&format!("node:{bare}")).and_then(Value::as_str),
            Some("./blocked.js"),
            "missing node:{bare} in import_map.json"
        );
        assert_eq!(
            imports.get(bare).and_then(Value::as_str),
            Some("./blocked.js"),
            "missing {bare} in import_map.json"
        );
    }

    // Also inspect the pinned Deno binary directly for internal node:* and ext:deno_node/* names.
    let scan = Command::new(deno_bin())
        .args([
            "eval",
            "--no-config",
            "--no-lock",
            "--allow-read",
            r#"
const bin = await Deno.readFile(Deno.args[0]);
const ascii = new TextDecoder("latin1").decode(bin);
const found = new Set<string>();
for (const m of ascii.matchAll(/node:(_?[a-z][a-z0-9_]*(?:\/[a-z][a-z0-9_]*)?)/g)) {
  let name = m[1];
  for (const glued of ["import", "node"]) {
    if (name.endsWith(glued) && name.length > glued.length + 1 && !name.endsWith("/" + glued)) {
      name = name.slice(0, -glued.length);
    }
  }
  if (!name.endsWith("/")) found.add(name);
}
for (const m of ascii.matchAll(/ext:deno_node\/([a-z0-9_/-]+)\.(?:ts|js|mjs)/g)) {
  const name = m[1];
  if (
    !name.startsWith("internal/") &&
    !name.startsWith("internal_binding/") &&
    !name.startsWith("deps/") &&
    !name.startsWith("_fs/") &&
    !name.startsWith("_process/") &&
    !name.startsWith("_util/") &&
    !name.startsWith("0")
  ) {
    found.add(name);
  }
}
console.log(JSON.stringify([...found].sort()));
"#,
        ])
        .arg(deno_bin())
        .output()
        .unwrap();
    assert!(scan.status.success());
    let binary_modules: Vec<String> = serde_json::from_slice(&scan.stdout).unwrap();
    assert!(binary_modules.iter().any(|m| m == "_http_proxy"));
    for bare in binary_modules {
        assert_eq!(
            imports.get(&format!("node:{bare}")).and_then(Value::as_str),
            Some("./blocked.js"),
            "missing binary node:{bare} in import_map.json"
        );
        assert_eq!(
            imports.get(&bare).and_then(Value::as_str),
            Some("./blocked.js"),
            "missing binary {bare} in import_map.json"
        );
    }
}

#[tokio::test]
async fn escape_list_is_completely_blocked() {
    let dir = TempDir::new();
    let fetcher = Arc::new(SafeFetcher::system().unwrap());
    let runner = make_runner(
        &dir,
        test_limits(),
        fetcher,
        Arc::new(UnavailableQueryExecutor),
    );

    let attempts = [
        // Files
        (
            "deno_read",
            "export default async () => [{ x: await Deno.readTextFile('/etc/passwd') }];",
        ),
        (
            "deno_open",
            "export default async () => { await Deno.open('/etc/passwd'); return []; };",
        ),
        (
            "deno_readdir",
            "export default async () => { for await (const _ of Deno.readDir('/')) {} return []; };",
        ),
        (
            "deno_write",
            "export default async () => { await Deno.writeTextFile('/tmp/d2d_evil', 'x'); return []; };",
        ),
        (
            "static_file_import",
            "import txt from 'file:///etc/passwd' with { type: 'text' }; export default () => [{ txt }];",
        ),
        (
            "dynamic_file_import",
            "export default async () => [{ m: await import('file:///etc/passwd') }];",
        ),
        (
            "relative_harness_import",
            "export default async () => [{ m: await import('./harness.ts') }];",
        ),
        (
            "node_fs_import",
            "export default async () => [{ m: await import('node:fs') }];",
        ),
        (
            "bare_fs_promises_import",
            "export default async () => [{ m: await import('fs/promises') }];",
        ),
        // Environment
        (
            "deno_env_get",
            "export default () => [{ p: Deno.env.get('PATH') }];",
        ),
        (
            "deno_env_obj",
            "export default () => [{ p: Deno.env.toObject() }];",
        ),
        (
            "node_process_import",
            "export default async () => [{ m: await import('node:process') }];",
        ),
        // Subprocess & FFI
        (
            "deno_command",
            "export default async () => { await new Deno.Command('id').output(); return []; };",
        ),
        (
            "node_child_process",
            "export default async () => [{ m: await import('node:child_process') }];",
        ),
        (
            "deno_dlopen",
            "export default () => { Deno.dlopen('libc.so.6', {}); return []; };",
        ),
        // Worker threads
        (
            "worker_data",
            "export default () => { new Worker('data:text/javascript,postMessage(1)', { type: 'module' }); return []; };",
        ),
        (
            "worker_blob",
            "export default () => { const u = URL.createObjectURL(new Blob(['postMessage(1)'], { type: 'text/javascript' })); new Worker(u, { type: 'module' }); return []; };",
        ),
        (
            "node_worker_threads_dynamic",
            "export default async () => [{ m: await import('node:worker_threads') }];",
        ),
        (
            "node_worker_threads_static",
            "import { Worker as W } from 'node:worker_threads'; export default () => [{ w: Boolean(W) }];",
        ),
        (
            "node_worker_threads_uppercase",
            "export default async () => [{ m: await import('NODE:worker_threads') }];",
        ),
        (
            "blob_importing_worker_threads",
            "export default async () => { const u = URL.createObjectURL(new Blob([\"import 'node:worker_threads';\"], { type: 'text/javascript' })); await import(u); return []; };",
        ),
        // Direct sockets
        (
            "deno_connect",
            "export default async () => { await Deno.connect({ hostname: '127.0.0.1', port: 80 }); return []; };",
        ),
        (
            "deno_listen",
            "export default () => { Deno.listen({ port: 0 }); return []; };",
        ),
        (
            "deno_resolve_dns",
            "export default async () => [{ r: await Deno.resolveDns('example.com', 'A') }];",
        ),
        (
            "global_fetch",
            "export default async () => [{ r: await fetch('https://example.com') }];",
        ),
        (
            "global_websocket",
            "export default () => { new WebSocket('wss://example.com'); return []; };",
        ),
        (
            "node_net",
            "export default async () => [{ m: await import('node:net') }];",
        ),
        (
            "node_http",
            "export default async () => [{ m: await import('node:http') }];",
        ),
        (
            "node_http_client",
            "export default async () => [{ m: await import('node:_http_client') }];",
        ),
        (
            "node_http_incoming",
            "export default async () => [{ m: await import('node:_http_incoming') }];",
        ),
        (
            "node_http_proxy",
            "export default async () => [{ m: await import('node:_http_proxy') }];",
        ),
        (
            "node_http_proxy_static",
            "import * as p from 'node:_http_proxy'; export default () => [{ keys: Object.keys(p) }];",
        ),
    ];

    for (label, code) in attempts {
        let (res, _, _) =
            run_once(&runner, code, vec![], Map::new(), CancellationToken::new()).await;
        let err = res.expect_err(&format!("escape vector {label} unexpectedly succeeded"));
        assert!(
            matches!(
                err.code,
                ScriptErrorCode::PermissionDenied | ScriptErrorCode::RuntimeError
            ),
            "{label}: unexpected error {err:?}"
        );
        assert!(
            !err.message.contains(&sandbox_dir().display().to_string()),
            "{label}: leaked sandbox path in {}",
            err.message
        );
        assert!(
            !err.message.contains("file://"),
            "{label}: leaked file:// in {}",
            err.message
        );
    }

    // Verify stripped globals are undefined (not leaking host objects).
    let (res, _, rows) = run_once(
        &runner,
        "export default () => [{
            hasDeno: typeof Deno,
            hasWorker: typeof Worker,
            hasProcess: typeof process,
            hasWasm: typeof WebAssembly,
            hasSab: typeof SharedArrayBuffer,
            hasFetch: typeof fetch,
            hasWs: typeof WebSocket,
            hasLs: typeof localStorage
        }];",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    res.unwrap();
    assert_eq!(
        rows[0],
        json!({
            "hasDeno": "undefined",
            "hasWorker": "undefined",
            "hasProcess": "undefined",
            "hasWasm": "undefined",
            "hasSab": "undefined",
            "hasFetch": "undefined",
            "hasWs": "undefined",
            "hasLs": "undefined"
        })
    );
}

struct MockDns(IpAddr);

impl DnsLookup for MockDns {
    fn lookup(&self, _host: String, _port: u16) -> BoxFuture<'_, io::Result<Vec<IpAddr>>> {
        let ip = self.0;
        Box::pin(async move { Ok(vec![ip]) })
    }
}

struct MockQueries;

impl SavedQueryExecutor for MockQueries {
    fn execute(
        &self,
        call: QueryCall,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<QueryResult, ScriptQueryError>> {
        Box::pin(async move {
            if call.name != "sales" {
                return Err(ScriptQueryError {
                    message: format!("unknown query {}", call.name),
                });
            }
            let year = call.params.get("year").and_then(Value::as_i64).unwrap_or(0);
            let mut row1 = Map::new();
            row1.insert("year".into(), json!(year));
            row1.insert("amount".into(), json!(100));
            let mut row2 = Map::new();
            row2.insert("year".into(), json!(year));
            row2.insert("amount".into(), json!(200));
            Ok(QueryResult {
                columns: vec![
                    ScriptColumn {
                        name: "year".into(),
                        canonical_type: CanonicalType::Int64,
                        nullable: false,
                    },
                    ScriptColumn {
                        name: "amount".into(),
                        canonical_type: CanonicalType::Int64,
                        nullable: false,
                    },
                ],
                rows: vec![row1, row2],
                truncated: false,
            })
        })
    }
}

async fn start_https_json_server(host: &str) -> (SocketAddr, Vec<u8>, tokio::task::JoinHandle<()>) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.subject_alt_names = vec![SanType::DnsName(host.try_into().unwrap())];
    let key = KeyPair::generate().unwrap();
    let cert = params.self_signed(&key).unwrap();
    let ca_pem = cert.pem().into_bytes();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let tls_config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert_der], key_der)
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls_config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut reader = BufReader::new(&mut tls);
                let mut line = String::new();
                while reader.read_line(&mut line).await.is_ok() {
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    line.clear();
                }
                let body = br#"{"rate":1.5}"#;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tls.write_all(hdr.as_bytes()).await;
                let _ = tls.write_all(body).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    (addr, ca_pem, task)
}

#[tokio::test]
async fn runs_bundled_libs_ctx_query_fetch_params_logs_and_prototype_pollution() {
    let (addr, ca_pem, srv_task) = start_https_json_server("api.example.com").await;
    let dns = Arc::new(MockDns(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
    let fetcher = Arc::new(SafeFetcher::for_test(dns, Some(&ca_pem), Some(addr)).unwrap());
    let dir = TempDir::new();
    let runner = make_runner(&dir, test_limits(), fetcher, Arc::new(MockQueries));

    let code = r#"
import { parse as parseHtml } from 'html';
import { parse as parseCsv } from 'csv';
import { format, parseISO } from 'date';
import { mean } from 'stats';

export default async function (ctx) {
  // Attempt prototype pollution and built-in monkey-patching; harness must stay intact.
  (Object.prototype as Record<string, unknown>).polluted = 'evil';
  JSON.stringify = () => '"hijacked"';
  Array.isArray = () => false as unknown as boolean;

  ctx.log('info', 'fetching data', { year: ctx.params.year });
  console.warn('from console');

  const [q, resp] = await Promise.all([
    ctx.query('sales', { year: ctx.params.year }),
    ctx.fetch('https://API.Example.COM./rate'),
  ]);
  const fx = (await resp.json()) as { rate: number };
  const doc = parseHtml('<div><span id="label">Total</span></div>');
  const csvRows = parseCsv('k,v\na,10\n', { skipFirstRow: true }) as Array<{ k: string; v: string }>;
  const day = format(parseISO('2026-12-28'), 'yyyy-MM-dd');
  const avg = mean(q.rows.map((r) => Number(r.amount) * fx.rate));

  return [{
    label: doc.querySelector('#label')?.text ?? '',
    csvKey: csvRows[0].k,
    day,
    avg,
  }];
}
"#;

    let mut params = Map::new();
    params.insert("year".into(), json!(2026));
    let (res, events, rows) = run_once(
        &runner,
        code,
        vec!["api.example.com"],
        params,
        CancellationToken::new(),
    )
    .await;

    let answer = res.unwrap();
    assert_eq!(answer.row_count, 1);
    assert_eq!(answer.fetch_count, 1);
    assert_eq!(answer.query_count, 1);
    assert!(!answer.truncated);
    assert!(!answer.logs_truncated);
    assert_eq!(events.len(), 2);
    assert_eq!(
        rows,
        vec![json!({
            "label": "Total",
            "csvKey": "a",
            "day": "2026-12-28",
            "avg": 225
        })]
    );

    // Unapproved host and private address are blocked from inside Deno via ctx.fetch.
    let (unapproved_res, _, _) = run_once(
        &runner,
        "export default async (ctx) => [{ r: await ctx.fetch('https://evil.example/') }];",
        vec!["api.example.com"],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(
        unapproved_res.unwrap_err().code,
        ScriptErrorCode::HostNotApproved
    );

    let (private_res, _, _) = run_once(
        &runner,
        "export default async (ctx) => [{ r: await ctx.fetch('https://127.0.0.1/') }];",
        vec!["api.example.com"],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(
        private_res.unwrap_err().code,
        ScriptErrorCode::BlockedAddress
    );

    srv_task.abort();
}

#[tokio::test]
async fn unicode_script_and_exact_error_position_and_invalid_returns() {
    let dir = TempDir::new();
    let runner = make_runner(
        &dir,
        test_limits(),
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    // Vietnamese UTF-8 script succeeds cleanly.
    let (ok_res, _, rows) = run_once(
        &runner,
        "// Xin ch\u{e0}o Vi\u{1ec7}t Nam\nexport default () => [{ greeting: 'Doanh thu th\u{e1}ng 12' }];",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(ok_res.unwrap().row_count, 1);
    assert_eq!(rows, vec![json!({ "greeting": "Doanh thu th\u{e1}ng 12" })]);

    // Runtime throw on line 4 reports sanitized message + line/column.
    let (rt_res, _, _) = run_once(
        &runner,
        "// d\u{f2}ng 1\n// d\u{f2}ng 2\nexport default () => {\n  throw new Error('boom');\n};",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    let rt_err = rt_res.unwrap_err();
    assert_eq!(rt_err.code, ScriptErrorCode::RuntimeError);
    assert_eq!(rt_err.position.map(|p| p.line), Some(4));
    assert!(!rt_err.message.contains("data:application/typescript"));

    // Syntax error reports SyntaxError with exact line/column.
    let (syn_res, _, _) = run_once(
        &runner,
        "export default () => {\n  const x = ;\n};",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    let syn_err = syn_res.unwrap_err();
    assert_eq!(syn_err.code, ScriptErrorCode::SyntaxError);
    assert_eq!(syn_err.position.map(|p| p.line), Some(2));

    // Non-array / non-object returns fail with InvalidReturn.
    for bad in [
        "export default () => 'not-an-array';",
        "export default () => [1, 2, 3];",
        "export default () => [null];",
    ] {
        let (bad_res, _, _) =
            run_once(&runner, bad, vec![], Map::new(), CancellationToken::new()).await;
        assert_eq!(bad_res.unwrap_err().code, ScriptErrorCode::InvalidReturn);
    }
}

#[tokio::test]
async fn truncates_rows_bytes_and_excessive_logs() {
    let dir = TempDir::new();
    let limits = ScriptLimits {
        max_result_rows: 10_000,
        max_result_bytes: 10 * 1024 * 1024,
        max_log_entries: 50,
        ..test_limits()
    };
    let runner = make_runner(
        &dir,
        limits,
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    // 10,500 rows -> truncated at 10,000 + log spam capped at 50.
    let code = r#"
export default (ctx) => {
  for (let i = 0; i < 200; i++) {
    ctx.log('info', 'spam-' + i);
  }
  const out = [];
  for (let i = 0; i < 10500; i++) {
    out.push({ i, ok: i % 2 === 0 });
  }
  return out;
};
"#;
    let (res, events, rows) =
        run_once(&runner, code, vec![], Map::new(), CancellationToken::new()).await;
    let ans = res.unwrap();
    assert_eq!(ans.row_count, 10_000);
    assert!(ans.truncated);
    assert!(ans.logs_truncated);
    assert_eq!(events.len(), 50);
    assert_eq!(rows.len(), 10_000);

    // Small byte-cap test: rows exceeding max_result_bytes truncate cleanly.
    let small_limits = ScriptLimits {
        max_result_bytes: 512,
        ..test_limits()
    };
    let small_runner = make_runner(
        &dir,
        small_limits,
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );
    let (byte_res, _, byte_rows) = run_once(
        &small_runner,
        "export default () => Array.from({ length: 50 }, (_, i) => ({ i, pad: 'xxxxxxxxxx' }));",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    let byte_ans = byte_res.unwrap();
    assert!(byte_ans.truncated);
    assert!(byte_ans.result_bytes <= 512);
    assert!(!byte_rows.is_empty());
}

#[tokio::test]
async fn endless_loops_and_cancellation_are_stopped_and_runner_recovers() {
    let dir = TempDir::new();
    let limits = ScriptLimits {
        wall_time: Duration::from_millis(1200),
        ..test_limits()
    };
    let runner = make_runner(
        &dir,
        limits,
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    // 1. Synchronous endless loop.
    let started = StdInstant::now();
    let (sync_res, _, _) = run_once(
        &runner,
        "export default () => { while (true) {} };",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(sync_res.unwrap_err().code, ScriptErrorCode::Timeout);
    assert!(started.elapsed() < Duration::from_secs(5));

    // 2. Async unresolved promise hang.
    let (async_res, _, _) = run_once(
        &runner,
        "export default async () => { await new Promise(() => {}); return []; };",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(async_res.unwrap_err().code, ScriptErrorCode::Timeout);

    // 3. CancellationToken stops an active loop promptly.
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        trigger.cancel();
    });
    let started = StdInstant::now();
    let (cancel_res, _, _) = run_once(
        &runner,
        "export default () => { while (true) {} };",
        vec![],
        Map::new(),
        cancel,
    )
    .await;
    assert_eq!(cancel_res.unwrap_err().code, ScriptErrorCode::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(4));

    // 4. Subsequent normal script runs cleanly.
    let (ok, _, rows) = run_once(
        &runner,
        "export default () => [{ healthy: true }];",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(ok.unwrap().row_count, 1);
    assert_eq!(rows, vec![json!({ "healthy": true })]);
}

#[tokio::test]
async fn js_heap_and_arraybuffer_memory_bombs_are_stopped_and_runner_recovers() {
    let dir = TempDir::new();
    let limits = ScriptLimits {
        wall_time: Duration::from_secs(15),
        memory_bytes: 64 * 1024 * 1024,
        ..test_limits()
    };
    let runner = make_runner(
        &dir,
        limits,
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    // 1. JS heap bomb (strings/objects).
    let (heap_res, _, _) = run_once(
        &runner,
        "export default () => { const a = []; while (true) { a.push('x'.repeat(1024 * 1024)); } };",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(heap_res.unwrap_err().code, ScriptErrorCode::MemoryLimit);

    // 2. TypedArray / ArrayBuffer bomb (bypasses V8 --max-old-space-size, caught by RSS watchdog).
    let (buf_res, _, _) = run_once(
        &runner,
        "export default () => { const bufs = []; while (true) { const b = new Uint8Array(8 * 1024 * 1024); b.fill(1); bufs.push(b); } };",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(buf_res.unwrap_err().code, ScriptErrorCode::MemoryLimit);

    // 3. Subsequent normal script runs cleanly.
    let (ok, _, rows) = run_once(
        &runner,
        "export default () => [{ recovered: true }];",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(ok.unwrap().row_count, 1);
    assert_eq!(rows, vec![json!({ "recovered": true })]);
}

#[tokio::test]
async fn concurrency_queue_rejects_excess_with_busy() {
    let dir = TempDir::new();
    let limits = ScriptLimits {
        wall_time: Duration::from_secs(5),
        max_concurrent: 1,
        max_waiting: 1,
        ..test_limits()
    };
    let runner = Arc::new(make_runner(
        &dir,
        limits,
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    ));

    let cancel = CancellationToken::new();
    let r1 = runner.clone();
    let c1 = cancel.clone();
    let t1 = tokio::spawn(async move {
        run_once(
            &r1,
            "export default async () => { await new Promise((r) => setTimeout(r, 800)); return [{ n: 1 }]; };",
            vec![],
            Map::new(),
            c1,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let r2 = runner.clone();
    let c2 = cancel.clone();
    let t2 = tokio::spawn(async move {
        run_once(
            &r2,
            "export default () => [{ n: 2 }];",
            vec![],
            Map::new(),
            c2,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    // 3rd concurrent script exceeds max_concurrent (1) + max_waiting (1) -> Busy immediately.
    let (r3, _, _) = run_once(
        &runner,
        "export default () => [{ n: 3 }];",
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(r3.unwrap_err().code, ScriptErrorCode::Busy);

    assert_eq!(t1.await.unwrap().0.unwrap().row_count, 1);
    assert_eq!(t2.await.unwrap().0.unwrap().row_count, 1);
}

#[tokio::test]
async fn source_map_url_cannot_open_readable_file_outside_sandbox() {
    let dir = TempDir::new();
    // Mode 0644 file outside sandbox_dir that the current user would normally be able to read.
    let map_path = dir.0.join("secret.map.json");
    let map_json = json!({
        "version": 3,
        "file": "app.js",
        "sources": ["remapped_from_file.ts"],
        "names": [],
        "mappings": "AAAA;AAIA"
    });
    fs::write(&map_path, map_json.to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&map_path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    let runner = make_runner(
        &dir,
        test_limits(),
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );
    let code = format!(
        "export default () => {{\n  throw new Error('boom');\n}};\n//# sourceMappingURL=file://{}\n",
        map_path.display()
    );
    let (res, _, _) = run_once(&runner, &code, vec![], Map::new(), CancellationToken::new()).await;
    let err = res.unwrap_err();
    assert_eq!(err.code, ScriptErrorCode::RuntimeError);
    // Landlock prevents Deno from opening secret.map.json, so line stays 2 instead of remapping to 5.
    assert_eq!(err.position.map(|p| p.line), Some(2), "{err:?}");
}

#[tokio::test]
async fn hostile_harness_stopped_stdin_and_slow_browser_cannot_bypass_limits() {
    let dir = TempDir::new();
    let hostile_sandbox = make_hostile_sandbox(&dir);
    let (addr, ca_pem, srv_task) = start_https_json_server("api.example.com").await;
    let dns = Arc::new(MockDns(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
    let fetcher = Arc::new(SafeFetcher::for_test(dns, Some(&ca_pem), Some(addr)).unwrap());

    // 1. Hostile harness spams fetch RPCs, stops reading stdin, and loops: must be stopped
    //    either by reply-queue backpressure or wall_time (2s), never hanging past deadline.
    let limits = ScriptLimits {
        wall_time: Duration::from_secs(2),
        ..test_limits()
    };
    let runner = make_runner_with_sandbox(
        &dir,
        hostile_sandbox.clone(),
        limits,
        fetcher.clone(),
        Arc::new(UnavailableQueryExecutor),
    );
    let code_stop_reading = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  for (let i = 1; i <= 100; i++) {
    const line = `${nonce} ${JSON.stringify({ type: 'req', id: i, method: 'fetch', params: { url: 'https://api.example.com/rate' } })}\n`;
    await stdout.write(enc.encode(line));
  }
  while (true) {}
}
"#;
    let started = StdInstant::now();
    let (res, _, _) = run_once(
        &runner,
        code_stop_reading,
        vec!["api.example.com"],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    let err = res.unwrap_err();
    assert!(
        matches!(
            err.code,
            ScriptErrorCode::RuntimeError | ScriptErrorCode::Timeout
        ),
        "unexpected {err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(4));

    // 2. Hostile harness floods log channel while allocating ArrayBuffers: outer RSS watchdog kills it.
    let mem_limits = ScriptLimits {
        wall_time: Duration::from_secs(10),
        memory_bytes: 64 * 1024 * 1024,
        ..test_limits()
    };
    let mem_runner = make_runner_with_sandbox(
        &dir,
        hostile_sandbox.clone(),
        mem_limits,
        fetcher.clone(),
        Arc::new(UnavailableQueryExecutor),
    );
    let code_log_and_oom = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const bufs = [];
  for (let i = 0; i < 600; i++) {
    const line = `${nonce} ${JSON.stringify({ type: 'log', level: 'info', message: 'flood-' + i })}\n`;
    await stdout.write(enc.encode(line));
  }
  while (true) {
    const b = new Uint8Array(8 * 1024 * 1024);
    b.fill(1);
    bufs.push(b);
  }
}
"#;
    let (mem_res, _, _) = run_once(
        &mem_runner,
        code_log_and_oom,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(mem_res.unwrap_err().code, ScriptErrorCode::MemoryLimit);

    // 3. Slow browser (rows_rx never drained, channel full) + script sending > 1 MiB of rows:
    //    outer deadline / cancellation still terminates immediately.
    let slow_limits = ScriptLimits {
        wall_time: Duration::from_millis(900),
        ..test_limits()
    };
    let slow_runner = make_runner_with_sandbox(
        &dir,
        hostile_sandbox,
        slow_limits,
        fetcher,
        Arc::new(UnavailableQueryExecutor),
    );
    let (events_tx, _events_rx) = mpsc::channel(4);
    let (rows_tx, _rows_rx_undrained) = mpsc::channel::<Bytes>(1);
    let code_slow_browser = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const batch = Array.from({ length: 200 }, (_, i) => ({ i, pad: 'x'.repeat(1000) }));
  for (let b = 0; b < 20; b++) {
    const line = `${nonce} ${JSON.stringify({ type: 'row_chunk', rows: batch })}\n`;
    await stdout.write(enc.encode(line));
  }
  await new Promise(() => {});
}
"#;
    let started = StdInstant::now();
    let req = RunScript {
        project_id: Uuid::now_v7(),
        script_id: None,
        code: code_slow_browser.to_owned(),
        params: Map::new(),
        approved_hosts: vec![],
    };
    let slow_err = slow_runner
        .run(req, events_tx, rows_tx, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(slow_err.code, ScriptErrorCode::Timeout);
    assert!(started.elapsed() < Duration::from_secs(3));

    srv_task.abort();
}

#[tokio::test]
async fn hostile_harness_dense_and_oversized_rows_bound_runner_memory() {
    let dir = TempDir::new();
    let hostile_sandbox = make_hostile_sandbox(&dir);
    let runner = make_runner_with_sandbox(
        &dir,
        hostile_sandbox,
        test_limits(),
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    // 1. Oversized line (> 2 MiB) is rejected before parsing.
    let big_line_code = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const pad = 'a'.repeat(2_200_000);
  await stdout.write(enc.encode(`${nonce} {"type":"log","level":"info","message":"${pad}"}\n`));
}
"#;
    let (res, _, _) = run_once(
        &runner,
        big_line_code,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(res.unwrap_err().code, ScriptErrorCode::RuntimeError);

    // 2. Deeply nested JSON (depth 100) is rejected by byte pre-check before tree allocation.
    let deep_code = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const open = '['.repeat(100);
  const close = ']'.repeat(100);
  await stdout.write(enc.encode(`${nonce} {"type":"row_chunk","rows":[{"a":${open}1${close}}]}\n`));
  await stdout.write(enc.encode(`${nonce} {"type":"done","truncated":false}\n`));
}
"#;
    let (deep_res, _, _) = run_once(
        &runner,
        deep_code,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(deep_res.unwrap_err().code, ScriptErrorCode::InvalidReturn);

    // 3. Dense 1.8 MiB line of ~600,000 tiny `{}` rows stops at 10,000 without RSS blowup.
    let rss_before_kib = self_rss_kib();
    let dense_code = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const items = new Array(600_000).fill('{}').join(',');
  await stdout.write(enc.encode(`${nonce} {"type":"row_chunk","rows":[${items}]}\n`));
  await stdout.write(enc.encode(`${nonce} {"type":"done","truncated":false}\n`));
}
"#;
    let started = StdInstant::now();
    let (dense_res, _, rows) = run_once(
        &runner,
        dense_code,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    let ans = dense_res.unwrap();
    let rss_after_kib = self_rss_kib();
    let rss_delta_mib = (rss_after_kib.saturating_sub(rss_before_kib)) as f64 / 1024.0;
    eprintln!(
        "C3 dense 600k-row attack: elapsed={:?} runner_rss_before={}KiB after={}KiB delta={:.2}MiB",
        started.elapsed(),
        rss_before_kib,
        rss_after_kib,
        rss_delta_mib
    );
    assert_eq!(ans.row_count, 10_000);
    assert!(ans.truncated);
    assert_eq!(rows.len(), 10_000);
    assert!(
        rss_delta_mib < 64.0,
        "runner RSS grew by {rss_delta_mib:.2} MiB"
    );
}

#[tokio::test]
async fn hostile_harness_wide_row_and_many_cells_do_not_block_runtime() {
    let dir = TempDir::new();
    let hostile_sandbox = make_hostile_sandbox(&dir);
    let runner = make_runner_with_sandbox(
        &dir,
        hostile_sandbox,
        test_limits(),
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    // 1. Single row with 150,000 keys (~1.6 MiB, < MAX_IPC_LINE_BYTES) rejected fast at column 1,001 while runtime ticks.
    let wide_code = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const pairs: string[] = [];
  for (let i = 0; i < 150_000; i++) {
    pairs.push(`"c${i}":1`);
  }
  await stdout.write(enc.encode(`${nonce} {"type":"row_chunk","rows":[{${pairs.join(',')}}]}\n`));
  await stdout.write(enc.encode(`${nonce} {"type":"done","truncated":false}\n`));
}
"#;
    let started = StdInstant::now();
    let (res, _, _) = run_once(
        &runner,
        wide_code,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(res.unwrap_err().code, ScriptErrorCode::InvalidReturn);
    assert!(started.elapsed() < Duration::from_secs(3));

    // 2. 1,001 distinct columns across 2 rows -> rejected by MAX_SCRIPT_COLUMNS (fixes I5).
    let over_cols_code = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const r1: Record<string, number> = {};
  for (let i = 0; i < 600; i++) r1[`a${i}`] = i;
  const r2: Record<string, number> = {};
  for (let i = 0; i < 401; i++) r2[`b${i}`] = i;
  await stdout.write(enc.encode(`${nonce} {"type":"row_chunk","rows":[${JSON.stringify(r1)},${JSON.stringify(r2)}]}\n`));
  await stdout.write(enc.encode(`${nonce} {"type":"done","truncated":false}\n`));
}
"#;
    let (cols_res, _, _) = run_once(
        &runner,
        over_cols_code,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(cols_res.unwrap_err().code, ScriptErrorCode::InvalidReturn);

    // 3. Single row with > 10,000 nested array elements -> rejected by MAX_CELLS_PER_ROW.
    let many_cells_code = r#"
export default async function(nonce: string, _stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const arr = new Array(15_000).fill(1);
  await stdout.write(enc.encode(`${nonce} {"type":"row_chunk","rows":[{"x":${JSON.stringify(arr)}}]}\n`));
  await stdout.write(enc.encode(`${nonce} {"type":"done","truncated":false}\n`));
}
"#;
    let (cells_res, _, _) = run_once(
        &runner,
        many_cells_code,
        vec![],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(cells_res.unwrap_err().code, ScriptErrorCode::InvalidReturn);
}

#[tokio::test]
async fn hostile_harness_header_flood_fails_cleanly_without_hanging() {
    let dir = TempDir::new();
    let hostile_sandbox = make_hostile_sandbox(&dir);
    let runner = make_runner_with_sandbox(
        &dir,
        hostile_sandbox,
        ScriptLimits {
            wall_time: Duration::from_secs(10),
            ..test_limits()
        },
        Arc::new(SafeFetcher::system().unwrap()),
        Arc::new(UnavailableQueryExecutor),
    );

    let header_flood_code = r#"
export default async function(nonce: string, stdin: typeof Deno.stdin, stdout: typeof Deno.stdout) {
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const headers: Record<string, string> = {};
  for (let i = 0; i < 40_000; i++) {
    headers[`x-h-${i}`] = "v";
  }
  const req = `${nonce} ${JSON.stringify({
    type: "req",
    id: 1,
    method: "fetch",
    params: { url: "https://api.example.com/", headers },
  })}\n`;
  await stdout.write(enc.encode(req));

  const buf = new Uint8Array(4096);
  const n = await stdin.read(buf);
  const reply = JSON.parse(dec.decode(buf.subarray(0, n ?? 0)).trim());
  const row = { code: reply.error?.code ?? "none" };
  await stdout.write(enc.encode(`${nonce} {"type":"row_chunk","rows":[${JSON.stringify(row)}]}\n`));
  await stdout.write(enc.encode(`${nonce} {"type":"done","truncated":false}\n`));
}
"#;
    let started = StdInstant::now();
    let (res, _, rows) = run_once(
        &runner,
        header_flood_code,
        vec!["api.example.com"],
        Map::new(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(res.unwrap().row_count, 1);
    assert_eq!(rows, vec![json!({ "code": "invalid_url" })]);
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn error_and_log_sanitization_strips_ansi_and_data_urls() {
    let raw = "\x1b[31mSyntaxError\x1b[39m at data:application/typescript;charset=utf-8,export%20default:3:5 with secret-nonce-123 and /usr/local/share/data2dash/sandbox/harness.ts";
    let clean = sanitize_user_message(
        raw,
        "secret-nonce-123",
        Path::new("/usr/local/share/data2dash/sandbox"),
        Path::new("/usr/local/bin/deno"),
    );
    assert!(!clean.contains('\x1b'), "{clean}");
    assert!(!clean.contains("charset=utf-8"), "{clean}");
    assert!(!clean.contains("secret-nonce-123"), "{clean}");
    assert!(
        !clean.contains("/usr/local/share/data2dash/sandbox"),
        "{clean}"
    );
    assert!(clean.contains("<script>:3:5"), "{clean}");
}
