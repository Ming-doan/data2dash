//! Runners behind bad and strict networks.

mod runner_support;
mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use data2dash_protocol::{CallError, Handlers, Incoming, limits::Timing};
use data2dash_runner::{
    client::{Client, Status},
    connect::{Network, ProxySettings, ServerAddress, Trust},
};
use data2dash_server::features::runners::RunnerIdentity;
use runner_support::{
    FAST, MINUTE, PATIENCE, TestServer, Wait, client, double, doubling, identity, known,
    net::{Authority, Proxy, Relay},
    run, start, test_runners,
};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

/// Cuts the network under a running request and repairs it. Returns how long the server and the
/// runner took to notice, and how long the runner took to come back.
async fn cut_and_repair(timing: Timing) -> [Duration; 3] {
    let limit = timing.silence + PATIENCE;
    let server = start(test_runners().with_timing(timing)).await;
    let relay = Relay::start(server.address).await;
    let identity = identity();
    let (notices, mut noticed) = mpsc::unbounded_channel();
    let handlers = doubling().on(move |_: Wait, incoming: Incoming<Wait>| {
        let notices = notices.clone();
        async move {
            let _ = notices.send("started");
            incoming.stop().cancelled().await;
            let _ = notices.send("stopped");
            Ok(())
        }
    });
    let url = format!("http://{}", relay.address);
    let mut runner = run(Client {
        timing,
        ..client(&url, identity, handlers)
    });
    runner.online().await;
    known(&server.state, identity.runner_id).await;
    let call = server
        .state
        .runners
        .call(identity.runner_id, Wait::default(), 5 * MINUTE)
        .await
        .unwrap();
    assert_eq!(noticed.recv().await, Some("started"));

    let cut = Instant::now();
    relay.cut();
    let on_server = async {
        let answer = timeout(limit, call.answer()).await.unwrap();
        assert_eq!(answer, Err(CallError::Disconnected));
        cut.elapsed()
    };
    let on_runner = async {
        let stopped = timeout(limit, noticed.recv()).await.unwrap();
        assert_eq!(stopped, Some("stopped"));
        cut.elapsed()
    };
    let (on_server, on_runner) = tokio::join!(on_server, on_runner);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(server.state.runners.get(identity.runner_id).is_none());

    let repaired = Instant::now();
    relay.repair();
    let online = runner
        .status
        .wait_for(|status| matches!(status, Status::Online(_)));
    timeout(MINUTE, online).await.unwrap().unwrap();
    let back = repaired.elapsed();
    known(&server.state, identity.runner_id).await;
    assert_eq!(double(&server.state, identity.runner_id, 3).await, 6);
    // The failed request was not sent again.
    assert!(noticed.try_recv().is_err());
    [on_server, on_runner, back]
}

#[tokio::test]
async fn a_cut_is_noticed_and_repaired_without_help() {
    let [on_server, on_runner, _] = cut_and_repair(FAST).await;

    let limit = FAST.silence + Duration::from_millis(300);
    assert!(on_server <= limit && on_runner <= limit);
}

/// The same with the real times. It takes more than a minute.
#[tokio::test]
#[ignore = "slow"]
async fn a_cut_is_noticed_within_60_seconds() {
    let [on_server, on_runner, back] = cut_and_repair(Timing::default()).await;

    println!("server {on_server:?}, runner {on_runner:?}, back after {back:?}");
    let limit = Duration::from_secs(60) + Duration::from_millis(500);
    assert!(on_server <= limit && on_runner <= limit);
    assert!(back <= Duration::from_secs(50));
}

const SERVER_NAME: &str = "data.example.com";

/// A server that only the proxy can find, with TLS in front.
async fn hidden_server(authority: &Authority) -> (TestServer, std::net::SocketAddr) {
    let server = start(test_runners()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = listener.local_addr().unwrap();
    authority.front(SERVER_NAME, listener, server.address).await;
    (server, front)
}

fn client_with_proxy(proxy: &str, trust: Trust, identity: RunnerIdentity) -> Client {
    let proxy = ProxySettings::read(|name| (name == "HTTPS_PROXY").then(|| proxy.to_owned()));
    let network = Network {
        proxy: proxy.unwrap(),
        trust,
    };
    Client {
        server: ServerAddress::parse(&format!("https://{SERVER_NAME}")).unwrap(),
        network,
        ..client("http://localhost", identity, doubling())
    }
}

#[tokio::test]
async fn a_runner_connects_through_an_https_proxy() {
    let authority = Authority::new();
    let (server, front) = hidden_server(&authority).await;

    for (scheme, tls) in [("http", None), ("https", Some(&authority))] {
        let proxy = Proxy::start(SERVER_NAME, front, tls).await;
        let identity = identity();
        let port = proxy.address.port();
        let url = format!("{scheme}://user:p%40ss@localhost:{port}");
        let trust = Trust::only(authority.roots());

        let mut runner = run(client_with_proxy(&url, trust, identity));

        runner.online().await;
        known(&server.state, identity.runner_id).await;
        assert_eq!(double(&server.state, identity.runner_id, 8).await, 16);
        assert_eq!(proxy.tunnels.load(Ordering::Relaxed), 1);
    }
}

#[tokio::test]
async fn a_wrong_login_or_a_wrong_certificate_stops_the_connection() {
    let authority = Authority::new();
    let (_server, front) = hidden_server(&authority).await;
    let proxy = Proxy::start(SERVER_NAME, front, None).await;
    let port = proxy.address.port();
    let trusted = Trust::only(authority.roots());
    let stranger = Trust::only(Authority::new().roots());

    for (login, trust, tunnels) in [("user:wrong@", trusted, 0), ("user:p%40ss@", stranger, 1)] {
        let url = format!("http://{login}localhost:{port}");
        let mut runner = run(client_with_proxy(&url, trust, identity()));
        let status = runner
            .until(|status| matches!(status, Status::Offline | Status::Online(_)))
            .await;
        assert!(matches!(status, Status::Offline));
        assert_eq!(proxy.tunnels.load(Ordering::Relaxed), tunnels);
    }
}

#[tokio::test]
async fn a_runner_that_starts_first_waits_for_the_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let handlers = Handlers::new().on(move |_: Wait, _| {
        counted.fetch_add(1, Ordering::Relaxed);
        async { Ok(()) }
    });
    let identity = identity();
    let mut runner = run(client(&format!("http://{address}"), identity, handlers));
    runner
        .until(|status| matches!(status, Status::Offline))
        .await;

    let listener = TcpListener::bind(address).await.unwrap();
    let state = runner_support::state(test_runners());
    let server = runner_support::serve(state, axum::Router::new(), listener).await;

    runner.online().await;
    let peer = known(&server.state, identity.runner_id).await;
    let call = peer.call(Wait::default(), MINUTE).await.unwrap();
    assert_eq!(call.answer().await, Ok(()));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
