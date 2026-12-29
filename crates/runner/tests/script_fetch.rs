use std::{
    convert::Infallible,
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use data2dash_runner::net::{
    ApprovedHosts, DnsLookup, FetchBudget, FetchError, FetchRequest, SafeFetcher,
    is_globally_routable_ip, normalize_host, validate_https_url,
};
use futures_util::future::BoxFuture;
use rcgen::{CertificateParams, KeyPair, SanType};
use rustls::ServerConfig;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::Instant,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

#[test]
fn globally_routable_ip_blocks_all_private_and_reserved_ranges() {
    let blocked = [
        "0.0.0.0",
        "0.10.20.30",
        "10.0.0.1",
        "10.255.255.254",
        "100.64.0.1",
        "100.127.255.254",
        "127.0.0.1",
        "127.255.255.254",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.254",
        "192.0.0.1",
        "192.0.2.1",
        "192.88.99.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.19.255.254",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::127.0.0.1",
        "::ffff:0:127.0.0.1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "::ffff:100.64.0.1",
        "64:ff9b::127.0.0.1",
        "64:ff9b:1::1",
        "100::1",
        "2001::1",
        "2001:2::1",
        "2001:10::1",
        "2001:20::1",
        "2001:db8::1",
        "2002:7f00:1::1",
        "3fff::1",
        "5f00::1",
        "fc00::1",
        "fd12:3456:789a::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
    ];
    for raw in blocked {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(!is_globally_routable_ip(ip), "expected {raw} to be blocked");
    }

    let allowed = [
        "1.1.1.1",
        "8.8.8.8",
        "93.184.216.34",
        "100.63.255.255",
        "100.128.0.1",
        "172.15.255.255",
        "172.32.0.1",
        "192.167.1.1",
        "192.169.1.1",
        "::ffff:93.184.216.34",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
    ];
    for raw in allowed {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(is_globally_routable_ip(ip), "expected {raw} to be allowed");
    }
}

#[test]
fn host_normalization_and_url_validation_are_strict_and_consistent() {
    let approved = ApprovedHosts::parse(&["API.Example.COM.", "b\u{fc}cher.example"]).unwrap();

    let (url, host) = validate_https_url("https://api.example.com./v1/items?q=1").unwrap();
    assert_eq!(host.as_url_host(), "api.example.com");
    assert_eq!(url.host_str(), Some("api.example.com"));
    assert!(approved.contains(&host));

    let (idn_url, idn_host) = validate_https_url("https://B\u{dc}CHER.example/").unwrap();
    assert_eq!(idn_host.as_url_host(), "xn--bcher-kva.example");
    assert_eq!(idn_url.host_str(), Some("xn--bcher-kva.example"));
    assert!(approved.contains(&idn_host));

    for bad_host in [
        "",
        "*.example.com",
        "https://api.example.com",
        "api.example.com:443",
        "api.example.com/path",
        "user@api.example.com",
        "127.0.0.1",
        "0177.0.0.1",
        "2130706433",
        "[::1]",
        "::ffff:127.0.0.1",
        "169.254.169.254",
    ] {
        assert!(
            normalize_host(bad_host).is_err(),
            "expected {bad_host} to fail"
        );
    }

    for bad_url in [
        "http://api.example.com/data",
        "file:///etc/passwd",
        "https://api.example.com:8443/data",
        "https://user:pass@api.example.com/data",
        "https://127.0.0.1/admin",
        "https://0x7f.1/admin",
        "https://2130706433/admin",
        "https://[::ffff:127.0.0.1]/admin",
        "https://169.254.169.254/latest/meta-data/",
    ] {
        assert!(
            validate_https_url(bad_url).is_err(),
            "expected {bad_url} to fail"
        );
    }
}

struct SequenceDns {
    calls: AtomicUsize,
    answers: Vec<Vec<IpAddr>>,
}

impl SequenceDns {
    fn new(answers: Vec<Vec<IpAddr>>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            answers,
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DnsLookup for SequenceDns {
    fn lookup(&self, host: String, _port: u16) -> BoxFuture<'_, io::Result<Vec<IpAddr>>> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        let answers = self.answers.clone();
        Box::pin(async move {
            if host == "private.example" {
                return Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]);
            }
            let ips = answers
                .get(idx)
                .or_else(|| answers.last())
                .cloned()
                .unwrap_or_default();
            Ok(ips)
        })
    }
}

struct TestTlsServer {
    addr: SocketAddr,
    ca_pem: Vec<u8>,
    connections: Arc<AtomicUsize>,
    _task: tokio::task::JoinHandle<()>,
}

async fn start_tls_server<F, Fut>(hosts: &[&str], handler: F) -> TestTlsServer
where
    F: Fn(String, Vec<(String, String)>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = (u16, Vec<(String, String)>, Vec<u8>)> + Send + 'static,
{
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    for host in hosts {
        params
            .subject_alt_names
            .push(SanType::DnsName((*host).try_into().unwrap()));
    }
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
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_count = connections.clone();
    let handler = Arc::new(handler);

    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            conn_count.fetch_add(1, Ordering::SeqCst);
            let acceptor = acceptor.clone();
            let handler = handler.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut reader = BufReader::new(&mut tls);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).await.is_err() {
                    return;
                }
                let mut headers = Vec::new();
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.is_err()
                        || line == "\r\n"
                        || line.is_empty()
                    {
                        break;
                    }
                    if let Some((name, val)) = line.trim_end().split_once(':') {
                        let lower = name.trim().to_ascii_lowercase();
                        let val = val.trim().to_owned();
                        if lower == "content-length" {
                            content_len = val.parse().unwrap_or(0);
                        }
                        headers.push((lower, val));
                    }
                }
                if content_len > 0 {
                    let mut body = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut body).await;
                }
                drop(reader);

                let (status, resp_headers, resp_body) = handler(req_line, headers).await;
                let mut raw = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in resp_headers {
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                raw.push_str("\r\n");
                let _ = tls.write_all(raw.as_bytes()).await;
                let _ = tls.write_all(&resp_body).await;
                let _ = tls.shutdown().await;
            });
        }
    });

    TestTlsServer {
        addr,
        ca_pem,
        connections,
        _task: task,
    }
}

fn default_budget() -> FetchBudget {
    FetchBudget::new(20, 5, 10 * 1024 * 1024, 1024 * 1024)
}

#[tokio::test]
async fn single_dns_lookup_pins_connection_and_subsequent_rebinding_is_blocked() {
    let srv = start_tls_server(&["api.example.com"], |req_line, headers| async move {
        let host = headers
            .iter()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let ae = headers
            .iter()
            .find(|(k, _)| k == "accept-encoding")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let body = format!("{req_line}|{host}|{ae}").into_bytes();
        (200, vec![], body)
    })
    .await;

    let dns = Arc::new(SequenceDns::new(vec![
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))],
    ]));
    let fetcher = SafeFetcher::for_test(dns.clone(), Some(&srv.ca_pem), Some(srv.addr)).unwrap();
    let approved = ApprovedHosts::parse(&["API.Example.COM."]).unwrap();
    let budget = default_budget();
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancel = CancellationToken::new();

    // First call: DNS returns public IP (called once), normalized host sent on wire.
    let resp = fetcher
        .fetch(
            FetchRequest {
                url: "https://API.Example.COM./hello".into(),
                method: "GET".into(),
                headers: vec![],
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(dns.call_count(), 1);
    assert_eq!(srv.connections.load(Ordering::SeqCst), 1);
    let text = String::from_utf8(resp.body).unwrap();
    assert!(text.contains("|api.example.com|identity"), "{text}");

    // Second call: DNS flips to 127.0.0.1 -> must not reuse pooled socket and must block.
    let err = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/hello".into(),
                method: "GET".into(),
                headers: vec![],
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err, FetchError::BlockedAddress);
    assert_eq!(dns.call_count(), 2);
    assert_eq!(srv.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn mixed_public_and_private_dns_answer_is_rejected_before_connecting() {
    let srv = start_tls_server(&["api.example.com"], |_, _| async {
        (200, vec![], b"should never connect".to_vec())
    })
    .await;

    let dns = Arc::new(SequenceDns::new(vec![vec![
        IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
        IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 1)),
    ]]));
    let fetcher = SafeFetcher::for_test(dns, Some(&srv.ca_pem), Some(srv.addr)).unwrap();
    let approved = ApprovedHosts::parse(&["api.example.com"]).unwrap();
    let budget = default_budget();

    let err = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/".into(),
                method: "GET".into(),
                headers: vec![],
                body: None,
            },
            &approved,
            &budget,
            Instant::now() + Duration::from_secs(10),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(err, FetchError::BlockedAddress);
    assert_eq!(srv.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn redirects_enforce_https_approved_hosts_private_ips_and_strip_auth() {
    let srv = start_tls_server(
        &["api.example.com", "cdn.example.com", "private.example"],
        |req_line, headers| async move {
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            match path {
                "/to-loopback" => (
                    302,
                    vec![("Location".into(), "https://127.0.0.1/secret".into())],
                    vec![],
                ),
                "/to-private-dns" => (
                    302,
                    vec![("Location".into(), "https://private.example/secret".into())],
                    vec![],
                ),
                "/to-unapproved" => (
                    302,
                    vec![("Location".into(), "https://evil.example/steal".into())],
                    vec![],
                ),
                "/to-http" => (
                    302,
                    vec![("Location".into(), "http://api.example.com/downgrade".into())],
                    vec![],
                ),
                "/to-cdn" => (
                    302,
                    vec![("Location".into(), "https://cdn.example.com/final".into())],
                    vec![],
                ),
                "/loop" => (
                    302,
                    vec![("Location".into(), "https://api.example.com/loop".into())],
                    vec![],
                ),
                "/final" => {
                    let has_auth = headers.iter().any(|(k, _)| k == "authorization");
                    (200, vec![], format!("auth={has_auth}").into_bytes())
                }
                _ => (404, vec![], vec![]),
            }
        },
    )
    .await;

    let dns = Arc::new(SequenceDns::new(vec![vec![IpAddr::V4(Ipv4Addr::new(
        93, 184, 216, 34,
    ))]]));
    let fetcher = SafeFetcher::for_test(dns, Some(&srv.ca_pem), Some(srv.addr)).unwrap();
    let approved =
        ApprovedHosts::parse(&["api.example.com", "cdn.example.com", "private.example"]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancel = CancellationToken::new();

    for (path, expected) in [
        ("/to-loopback", FetchError::BlockedAddress),
        ("/to-private-dns", FetchError::BlockedAddress),
        ("/to-unapproved", FetchError::HostNotApproved),
        (
            "/to-http",
            FetchError::RedirectBlocked("disallowed scheme or port"),
        ),
        ("/loop", FetchError::RedirectBlocked("too many redirects")),
    ] {
        let budget = default_budget();
        let err = fetcher
            .fetch(
                FetchRequest {
                    url: format!("https://api.example.com{path}"),
                    method: "GET".into(),
                    headers: vec![],
                    body: None,
                },
                &approved,
                &budget,
                deadline,
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(err, expected, "path={path}");
    }

    // Redirect to another approved host succeeds, strips Authorization, and counts both hops.
    let budget = default_budget();
    let ok = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/to-cdn".into(),
                method: "GET".into(),
                headers: vec![("Authorization".into(), "Bearer secret".into())],
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(ok.body, b"auth=false");
    assert_eq!(budget.remaining_requests(), 18);
}

#[tokio::test]
async fn enforces_request_budget_and_streaming_response_size_cap() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut params = CertificateParams::new(vec!["api.example.com".to_owned()]).unwrap();
    params.subject_alt_names = vec![SanType::DnsName("api.example.com".try_into().unwrap())];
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
    let _server = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut buf = [0u8; 1024];
                let _ = tls.read(&mut buf).await;
                // Send chunked response with NO Content-Length totaling > 10 MiB.
                let _ = tls
                    .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                    .await;
                let chunk = vec![b'x'; 1024 * 1024];
                for _ in 0..11 {
                    let hdr = format!("{:x}\r\n", chunk.len());
                    if tls.write_all(hdr.as_bytes()).await.is_err() {
                        return;
                    }
                    if tls.write_all(&chunk).await.is_err() {
                        return;
                    }
                    if tls.write_all(b"\r\n").await.is_err() {
                        return;
                    }
                }
                let _ = tls.write_all(b"0\r\n\r\n").await;
            });
        }
    });

    let dns = Arc::new(SequenceDns::new(vec![vec![IpAddr::V4(Ipv4Addr::new(
        93, 184, 216, 34,
    ))]]));
    let fetcher = SafeFetcher::for_test(dns, Some(&ca_pem), Some(addr)).unwrap();
    let approved = ApprovedHosts::parse(&["api.example.com"]).unwrap();
    let budget = FetchBudget::new(2, 5, 10 * 1024 * 1024, 1024 * 1024);
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancel = CancellationToken::new();

    let err = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/big".into(),
                method: "GET".into(),
                headers: vec![],
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err, FetchError::ResponseTooLarge);

    // Second request uses remaining budget (1), third fails with TooManyRequests.
    let _ = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/big".into(),
                method: "GET".into(),
                headers: vec![],
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await;
    let err = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/big".into(),
                method: "GET".into(),
                headers: vec![],
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err, FetchError::TooManyRequests);
}

#[tokio::test]
async fn excessive_request_headers_fail_cleanly_without_panicking() {
    let dns = Arc::new(SequenceDns::new(vec![vec![IpAddr::V4(Ipv4Addr::new(
        93, 184, 216, 34,
    ))]]));
    let fetcher = SafeFetcher::for_test(dns, None, None).unwrap();
    let approved = ApprovedHosts::parse(&["api.example.com"]).unwrap();
    let budget = default_budget();
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancel = CancellationToken::new();

    // 40,000 headers must fail with InvalidRequest rather than panicking in HeaderMap.
    let too_many: Vec<(String, String)> = (0..40_000)
        .map(|i| (format!("x-h-{i}"), "val".to_owned()))
        .collect();
    let err = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/".into(),
                method: "GET".into(),
                headers: too_many,
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err, FetchError::InvalidRequest);

    // > 16 KiB header bytes within 64 headers must also fail with InvalidRequest.
    let huge_val = "a".repeat(2048);
    let too_big: Vec<(String, String)> = (0..10)
        .map(|i| (format!("x-big-{i}"), huge_val.clone()))
        .collect();
    let err = fetcher
        .fetch(
            FetchRequest {
                url: "https://api.example.com/".into(),
                method: "GET".into(),
                headers: too_big,
                body: None,
            },
            &approved,
            &budget,
            deadline,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err, FetchError::InvalidRequest);
}

#[test]
fn proxy_bypass_error_explains_direct_connection_rule() {
    let msg = FetchError::ProxyBypassedFailed.to_string();
    assert!(msg.contains("HTTPS_PROXY"), "{msg}");
    assert!(msg.contains("directly"), "{msg}");
}

#[allow(dead_code)]
fn _assert_send<T: Send>(_v: T) -> Infallible {
    unreachable!()
}
