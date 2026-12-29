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
        ScriptRunner, UnavailableQueryExecutor,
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

fn make_runner(
    dir: &TempDir,
    limits: ScriptLimits,
    fetcher: Arc<SafeFetcher>,
    queries: Arc<dyn SavedQueryExecutor>,
) -> ScriptRunner {
    let layout = DataLayout::init(&dir.0, None).unwrap();
    let launcher = Launcher::new(layout, UserSwitch::CurrentUser);
    let config = ScriptConfig {
        deno_bin: deno_bin(),
        sandbox_dir: sandbox_dir(),
        limits,
    };
    ScriptRunner::new(launcher, config, fetcher, queries)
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
