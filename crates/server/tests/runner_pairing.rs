//! Pairing, login and revoke, with the real runner and with attackers. `docs/pairing.md` lists
//! the threats.

mod runner_support;
mod support;

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use axum::http::{Method, StatusCode};
use data2dash_protocol::{
    handshake::AuthChannel,
    identity::{PairingCode, PublicKeys},
    message::Hello,
};
use data2dash_runner::{
    client::{GaveUp, Status},
    connect::ServerAddress,
    credentials::{CredentialsError, StoredCredentials},
    identity::IdentityFiles,
};
use data2dash_server::{
    features::runners::{
        AuthError, Authenticated, PairedRunners, RunnerAuth, RunnerIdentity, Runners, Sighting,
    },
    http::client_ip::ClientIp,
    state::AppState,
};
use futures_util::future::{BoxFuture, join_all};
use runner_support::{
    PATIENCE, browser, double, known,
    pairing::{Hand, Opened, Owner, code, context, credentials, run, start, start_with, until},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::folder::TestFolder;
use tokio::{sync::Notify, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, client::IntoClientRequest},
};
use uuid::Uuid;

fn is_refused(decision: &Value, code: &str) -> bool {
    decision["type"] == "refused" && decision["code"] == code
}

async fn execute(db: &PgPool, sql: &'static str) {
    sqlx::query(sql).execute(db).await.unwrap();
}

#[sqlx::test]
async fn a_runner_pairs_once_and_then_needs_no_code(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let folder = TestFolder::new();
    assert_eq!(owner.list().await[0]["status"], "not_paired");

    let mut runner = run(&server, &folder, Some(&code));
    runner.online().await;

    let online = until(&owner, |runner| runner["status"] == "online").await;
    assert_eq!(online["keys"]["fingerprint"], runner.fingerprint);
    assert_eq!(online["software"], env!("CARGO_PKG_VERSION"));
    assert_eq!(online["connected_twice"], false);
    assert_eq!(double(&server.state, id, 21).await, 42);
    drop(runner);
    let offline = until(&owner, |runner| runner["status"] == "offline").await;
    assert!(offline["last_seen_at"].is_string(), "{offline}");

    // The setting with the used code often stays after the first start.
    for code in [Some(&code), None] {
        let mut runner = run(&server, &folder, code);
        runner.online().await;
        until(&owner, |runner| runner["status"] == "online").await;
        drop(runner);
        until(&owner, |runner| runner["status"] == "offline").await;
    }
}

#[sqlx::test]
async fn a_copied_command_cannot_be_used_a_second_time(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let (first, second) = (TestFolder::new(), TestFolder::new());
    let mut runner = run(&server, &first, Some(&code));
    runner.online().await;

    let copy = run(&server, &second, Some(&code));

    assert!(matches!(copy.gave_up().await, GaveUp::PairingCodeInvalid));
    assert_eq!(double(&server.state, id, 2).await, 4);
    let runners = owner.list().await;
    assert_eq!(runners.len(), 1);
    assert_eq!(runners[0]["keys"]["fingerprint"], runner.fingerprint);
}

#[sqlx::test]
async fn used_expired_replaced_and_wrong_codes_get_the_same_answer(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let mut refused = vec![PairingCode::parse("0000-0000-0000").unwrap()];

    let (_, used) = owner.create().await;
    assert_eq!(Hand::new().pair(&server, &used).await["type"], "welcome");
    refused.push(used);

    let (id, replaced) = owner.create().await;
    let path = format!("/{id}/pairing-code");
    let (status, body) = owner.request(Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    refused.push(replaced);
    let renewed = Hand::new().pair(&server, &code(&body)).await;
    assert_eq!(renewed["runner_id"], json!(id));

    let (id, revoked) = owner.create().await;
    assert_eq!(owner.revoke(id).await, StatusCode::NO_CONTENT);
    refused.push(revoked);

    let (_, expired) = owner.create().await;
    execute(
        &db,
        "UPDATE runners SET pairing_expires_at = now() WHERE paired_at IS NULL",
    )
    .await;
    refused.push(expired);

    for (number, code) in refused.iter().enumerate() {
        let decision = Hand::new().pair(&server, code).await;
        assert!(is_refused(&decision, "pairing_code_invalid"), "{number}");
    }
}

#[sqlx::test]
async fn a_code_lives_ten_minutes(db: PgPool) {
    let server = start(db.clone()).await;
    Owner::new(&server).await.create().await;

    let seconds: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM pairing_expires_at - created_at)::float8 FROM runners",
    )
    .fetch_one(&db)
    .await
    .unwrap();

    assert_eq!(seconds, 600.0);
}

#[sqlx::test]
async fn of_many_runners_with_one_code_only_one_gets_in(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (_, code) = owner.create().await;
    let hands: Vec<_> = (0..10).map(|_| Hand::new()).collect();
    // All have their challenge before the first one answers.
    let opened = join_all(hands.iter().map(|_| Opened::new(&server))).await;

    let answers = hands.iter().zip(opened).map(async |(hand, mut opened)| {
        let proof = hand.pairing(opened.context(&server), &code);
        opened.decision(&proof).await
    });
    let answers = join_all(answers).await;

    let accepted = answers.iter().filter(|it| it["type"] == "welcome").count();
    let refused = answers
        .iter()
        .filter(|it| is_refused(it, "pairing_code_invalid"))
        .count();
    assert_eq!((accepted, refused), (1, 9), "{answers:?}");
    let winner = answers
        .iter()
        .position(|it| it["type"] == "welcome")
        .unwrap();
    let runner = &owner.list().await[0];
    let fingerprint = hands[winner].keys.fingerprint();
    assert_eq!(runner["keys"]["fingerprint"], fingerprint);
}

#[sqlx::test]
async fn a_runner_that_missed_the_answer_can_repeat_its_pairing(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let folder = TestFolder::new();
    let mut runner = run(&server, &folder, Some(&code));
    runner.online().await;
    drop(runner);
    // As if the power went out before the ID was on the disk, for longer than the code lives.
    std::fs::remove_file(folder.join("runner.json")).unwrap();
    execute(&db, "UPDATE runners SET pairing_expires_at = now()").await;

    let mut again = run(&server, &folder, Some(&code));
    again.online().await;

    assert_eq!(double(&server.state, id, 2).await, 4);
    assert!(folder.join("runner.json").exists());
    // Nobody else can.
    let decision = Hand::new().pair(&server, &code).await;
    assert!(is_refused(&decision, "pairing_code_invalid"));
}

#[sqlx::test]
async fn a_revoked_runner_is_disconnected_and_cannot_return(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let folder = TestFolder::new();
    let mut runner = run(&server, &folder, Some(&code));
    runner.online().await;
    known(&server.state, id).await;

    let start = Instant::now();
    assert_eq!(owner.revoke(id).await, StatusCode::NO_CONTENT);
    assert!(server.state.runners.get(id).is_none());
    let gone = runner
        .status
        .wait_for(|status| !matches!(status, Status::Online(_)));
    timeout(Duration::from_secs(5), gone)
        .await
        .unwrap()
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));

    // It tries to come back by itself, after a restart, and with the old code.
    assert!(matches!(runner.gave_up().await, GaveUp::Revoked));
    for code in [None, Some(&code)] {
        let restarted = run(&server, &folder, code);
        assert!(matches!(restarted.gave_up().await, GaveUp::Revoked));
    }
    std::fs::remove_file(folder.join("runner.json")).unwrap();
    let without_id = run(&server, &folder, Some(&code)).gave_up().await;
    assert!(matches!(without_id, GaveUp::PairingCodeInvalid));

    // Its keys may be stolen, so a new code does not bring them back either.
    let (_, new_code) = owner.create().await;
    let same_keys = run(&server, &folder, Some(&new_code)).gave_up().await;
    assert!(matches!(same_keys, GaveUp::IdentityInUse));
    // The refused try did not use up the code. New keys can have it.
    let new_folder = TestFolder::new();
    let mut fresh = run(&server, &new_folder, Some(&new_code));
    fresh.online().await;
}

/// Holds a runner between its proof and its place among the connected ones.
struct SlowDoor {
    inner: PairedRunners,
    proved: std::sync::Arc<Notify>,
    go_on: std::sync::Arc<Notify>,
}

impl RunnerAuth for SlowDoor {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        address: ClientIp,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<Authenticated, AuthError>> {
        Box::pin(async move {
            let runner = self.inner.authenticate(hello, address, channel).await?;
            self.proved.notify_one();
            self.go_on.notified().await;
            Ok(runner)
        })
    }

    fn seen<'a>(
        &'a self,
        identity: RunnerIdentity,
        sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>> {
        self.inner.seen(identity, sighting)
    }
}

#[sqlx::test]
async fn a_revoke_in_the_middle_of_a_login_still_counts(db: PgPool) {
    let (proved, go_on) = <(std::sync::Arc<Notify>, std::sync::Arc<Notify>)>::default();
    let server = start_with(db.clone(), |state| AppState {
        runners: Runners::new(SlowDoor {
            inner: PairedRunners::new(db, state.config.public_origin.clone()),
            proved: proved.clone(),
            go_on: go_on.clone(),
        }),
        ..state
    })
    .await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let folder = TestFolder::new();
    let runner = run(&server, &folder, Some(&code));
    proved.notified().await;

    assert_eq!(owner.revoke(id).await, StatusCode::NO_CONTENT);
    go_on.notify_one();

    assert!(matches!(runner.gave_up().await, GaveUp::Revoked));
    assert!(server.state.runners.get(id).is_none());
}

#[sqlx::test]
async fn a_revoke_goes_on_when_the_browser_leaves(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let folder = TestFolder::new();
    let mut runner = run(&server, &folder, Some(&code));
    runner.online().await;
    let mut lock = db.begin().await.unwrap();
    sqlx::query("SELECT FROM runners FOR UPDATE")
        .execute(&mut *lock)
        .await
        .unwrap();

    let left = timeout(Duration::from_millis(300), owner.revoke(id)).await;
    assert!(left.is_err());
    assert!(server.state.runners.get(id).is_some());
    lock.rollback().await.unwrap();

    assert!(matches!(runner.gave_up().await, GaveUp::Revoked));
}

#[sqlx::test]
async fn a_proof_is_worth_nothing_on_another_connection(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let hand = Hand::new();
    let mut recorded = Opened::new(&server).await;
    let pairing = hand.pairing(recorded.context(&server), &code);
    // Whoever records a pairing and is faster cannot use it either.
    let mut thief = Opened::new(&server).await;
    let decision = thief.decision(&pairing).await;
    assert!(is_refused(&decision, "unauthorized"), "{decision}");
    assert_eq!(recorded.decision(&pairing).await["type"], "welcome");

    let mut recorded = Opened::new(&server).await;
    let login = hand.login(recorded.context(&server), id);
    assert_eq!(recorded.decision(&login).await["type"], "welcome");
    let mut thief = Opened::new(&server).await;
    assert_ne!(thief.challenge.nonce, recorded.challenge.nonce);
    let decision = thief.decision(&login).await;

    assert!(is_refused(&decision, "unauthorized"), "{decision}");
}

/// Another platform gets a proof for itself and passes it on to the real one.
#[sqlx::test]
async fn a_proof_for_another_platform_is_refused(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let hand = Hand::new();
    let evil = "https://evil.example.com";

    let mut opened = Opened::new(&server).await;
    let pairing = hand.pairing(context(evil, &opened.challenge.nonce), &code);
    let decision = opened.decision(&pairing).await;
    assert!(is_refused(&decision, "unauthorized"), "{decision}");

    assert_eq!(hand.pair(&server, &code).await["type"], "welcome");
    let mut opened = Opened::new(&server).await;
    let login = hand.login(context(evil, &opened.challenge.nonce), id);
    let decision = opened.decision(&login).await;
    assert!(is_refused(&decision, "unauthorized"), "{decision}");
}

#[sqlx::test]
async fn the_runner_signs_nothing_for_a_server_with_another_address(db: PgPool) {
    let server = start_with(db, |state| {
        let config = support::config(&[("D2D_PUBLIC_URL", "https://other.example.com")]);
        AppState::new(state.db, config)
    })
    .await;
    let code = PairingCode::parse("0000-0000-0000").unwrap();

    let gave_up = run(&server, &TestFolder::new(), Some(&code))
        .gave_up()
        .await;

    assert!(matches!(
        &gave_up,
        GaveUp::Credentials(CredentialsError::OtherPlatform { .. })
    ));
    assert!(gave_up.to_string().contains("https://other.example.com"));
}

#[sqlx::test]
async fn nobody_logs_in_as_another_runner(db: PgPool) {
    let server = start(db).await;
    let (ada, eve) = (Owner::new(&server).await, Owner::new(&server).await);
    let ((adas, adas_code), (eves, eves_code)) = (ada.create().await, eve.create().await);
    let (adas_hand, eves_hand) = (Hand::new(), Hand::new());
    assert_eq!(
        adas_hand.pair(&server, &adas_code).await["runner_id"],
        json!(adas)
    );
    assert_eq!(
        eves_hand.pair(&server, &eves_code).await["runner_id"],
        json!(eves)
    );

    let (_, unpaired_code) = ada.create().await;
    let unpaired = ada.list().await[1]["id"].as_str().unwrap().parse().unwrap();
    for runner_id in [adas, unpaired, Uuid::now_v7()] {
        let decision = eves_hand.log_in(&server, runner_id).await;
        assert!(is_refused(&decision, "unauthorized"), "{decision}");
    }
    // The public keys are no secret, so having them must not help.
    let copied = Hand {
        keys: adas_hand.keys,
        ..Hand::new()
    };
    let decision = copied.pair(&server, &unpaired_code).await;
    assert!(is_refused(&decision, "unauthorized"), "{decision}");

    assert_eq!(adas_hand.log_in(&server, adas).await["type"], "welcome");
}

#[sqlx::test]
async fn a_swapped_sealing_key_is_refused_and_leaves_the_code_unused(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let hand = Hand::new();
    let swapped = Hand {
        keys: PublicKeys {
            sealing_key: Hand::new().keys.signing_key,
            ..hand.keys
        },
        key: hand.key.clone(),
        ..Hand::new()
    };

    let decision = swapped.pair(&server, &code).await;

    assert!(is_refused(&decision, "unauthorized"), "{decision}");
    assert_eq!(hand.pair(&server, &code).await["runner_id"], json!(id));
}

#[sqlx::test]
async fn guessing_stops_after_a_few_attempts(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let paired = Hand::new();
    assert_eq!(paired.pair(&server, &code).await["type"], "welcome");
    let (_, open_code) = owner.create().await;

    let mut decisions = Vec::new();
    for guess in 0..12_u8 {
        let guess = PairingCode::from_random([guess; 12]);
        decisions.push(Hand::new().pair(&server, &guess).await["code"].clone());
    }

    // The pairing above was the first of ten.
    let (checked, refused) = decisions.split_at(9);
    assert!(checked.iter().all(|code| code == "pairing_code_invalid"));
    assert!(refused.iter().all(|code| code == "too_many_attempts"));
    // For this address the right code does not help any more either, or the limit would be none.
    let decision = Hand::new().pair(&server, &open_code).await;
    assert!(is_refused(&decision, "too_many_attempts"), "{decision}");
    // Paired runners at the same address are not held up.
    assert_eq!(paired.log_in(&server, id).await["type"], "welcome");
}

/// Somebody with a whole IPv6 network tries a wrong code from a new address each time.
#[sqlx::test]
async fn a_flood_of_wrong_codes_keeps_nobody_from_pairing(db: PgPool) {
    let server = start_with(db, |state| {
        let public_url = state.config.public_origin.as_str();
        let settings = [
            ("D2D_PUBLIC_URL", public_url),
            ("D2D_TRUSTED_PROXIES", "127.0.0.1"),
        ];
        AppState::new(state.db, support::config(&settings))
    })
    .await;
    let owner = Owner::new(&server).await;
    let (_, code) = owner.create().await;
    let folder = TestFolder::new();
    let refused = AtomicUsize::new(0);
    let hand = Hand::new();
    let wrong = PairingCode::parse("0000-0000-0000").unwrap();
    let flood = join_all((0..8).map(async |attacker| {
        for network in 0.. {
            let address = format!("2001:db8:{attacker:x}:{network:x}::1");
            let mut opened = Opened::from_address(&server, &address).await;
            let proof = hand.pairing(opened.context(&server), &wrong);
            let decision = opened.decision(&proof).await;
            assert!(is_refused(&decision, "pairing_code_invalid"), "{decision}");
            refused.fetch_add(1, Ordering::Relaxed);
        }
    }));

    let pairing = async {
        while refused.load(Ordering::Relaxed) < 400 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut runner = run(&server, &folder, Some(&code));
        let online = runner.status.wait_for(|status| {
            // At the first try, so not one refusal.
            assert!(!matches!(status, Status::Refused(_)));
            matches!(status, Status::Online(_))
        });
        timeout(PATIENCE, online).await.unwrap().unwrap();
        let during = refused.load(Ordering::Relaxed);
        while refused.load(Ordering::Relaxed) < during + 20 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    tokio::select! {
        _ = flood => unreachable!("it never ends"),
        () = pairing => {}
    }
}

#[sqlx::test]
async fn no_web_page_can_open_the_websocket_of_runners(db: PgPool) {
    let server = start(db).await;

    for origin in [
        &server.state.config.public_origin,
        "https://evil.example.com",
        "null",
    ] {
        let url = format!("ws://{}/ws/runner", server.address);
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());

        let refused = connect_async(request).await;

        assert!(
            matches!(&refused, Err(Error::Http(answer)) if answer.status() == 403),
            "{origin}"
        );
    }
}

#[sqlx::test]
async fn a_paired_runner_does_not_read_the_code(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (_, code) = owner.create().await;
    let folder = TestFolder::new();
    run(&server, &folder, Some(&code)).online().await;
    let address = ServerAddress::parse(&format!("http://{}", server.address)).unwrap();
    let load = |folder: &TestFolder| {
        let files = IdentityFiles::open(folder).unwrap();
        StoredCredentials::load(&address, files, Some("not a code"))
    };

    assert!(load(&folder).unwrap().runner_id().is_some());

    let error = load(&TestFolder::new()).err().unwrap();
    assert!(matches!(error, CredentialsError::InvalidCode(_)));
}

#[sqlx::test]
async fn only_runners_with_keys_leave_a_row_after_a_revoke(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (unpaired, _) = owner.create().await;
    let (paired, code) = owner.create().await;
    assert_eq!(Hand::new().pair(&server, &code).await["type"], "welcome");

    for id in [unpaired, paired] {
        assert_eq!(owner.revoke(id).await, StatusCode::NO_CONTENT);
    }

    let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM runners")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(left, [paired]);
    // Again, for a browser that missed the answer.
    assert_eq!(owner.revoke(paired).await, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn a_revoke_during_a_pairing_keeps_the_row_and_its_keys(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (id, _) = owner.create().await;
    let mut pairing = db.begin().await.unwrap();
    sqlx::query(
        "UPDATE runners SET paired_at = now(), signing_key = sha256('a'), sealing_key = sha256('b'),
             sealing_key_signature = sha512('c')",
    )
    .execute(&mut *pairing)
    .await
    .unwrap();

    let commit = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        pairing.commit().await.unwrap();
    };
    let (status, ()) = tokio::join!(owner.revoke(id), commit);

    assert_eq!(status, StatusCode::NO_CONTENT);
    let revoked: Vec<bool> = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM runners")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(revoked, [true]);
}

#[sqlx::test]
async fn a_copied_data_folder_is_shown_to_the_owner(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let mut events = browser::open_as(&server, &owner.token).await;
    let (_, code) = owner.create().await;
    let (folder, copy) = (TestFolder::new(), TestFolder::new());
    let mut runner = run(&server, &folder, Some(&code));
    runner.online().await;
    for file in ["identity.json", "runner.json"] {
        std::fs::copy(folder.join(file), copy.join(file)).unwrap();
    }

    // A restart alone is no reason for a warning, even when the old connection is still open.
    let _second = run(&server, &copy, None);
    let first_event = browser::next_event(&mut events).await;
    let second_event = browser::next_event(&mut events).await;
    assert_eq!(first_event["status"], "online");
    assert!(second_event.get("connected_twice").is_none());

    until(&owner, |runner| runner["connected_twice"] == true).await;
    let told = async { while browser::next_event(&mut events).await["connected_twice"] != true {} };
    timeout(PATIENCE, told).await.unwrap();
}

#[sqlx::test]
async fn the_runners_of_a_deleted_account_go_with_it(db: PgPool) {
    let server = start(db.clone()).await;
    let (ada, eve) = (Owner::new(&server).await, Owner::new(&server).await);
    let ((adas, adas_code), (eves, eves_code)) = (ada.create().await, eve.create().await);
    let (folder, other) = (TestFolder::new(), TestFolder::new());
    let mut runner = run(&server, &folder, Some(&adas_code));
    runner.online().await;
    let mut stays = run(&server, &other, Some(&eves_code));
    stays.online().await;
    known(&server.state, adas).await;
    known(&server.state, eves).await;

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(ada.account_id)
        .execute(&db)
        .await
        .unwrap();
    server.state.runners.disconnect_account(ada.account_id);

    assert!(server.state.runners.get(adas).is_none());
    let refused = runner
        .status
        .wait_for(|status| matches!(status, Status::Refused(_)));
    let refused = timeout(PATIENCE, refused).await.unwrap().unwrap().clone();
    assert!(matches!(refused, Status::Refused(code) if code == "unauthorized"));
    assert_eq!(double(&server.state, eves, 2).await, 4);
}

#[sqlx::test]
async fn a_database_that_is_down_accepts_nobody_and_ends_no_runner(db: PgPool) {
    let server = start(db.clone()).await;
    let owner = Owner::new(&server).await;
    let (id, code) = owner.create().await;
    let hand = Hand::new();
    assert_eq!(hand.pair(&server, &code).await["type"], "welcome");

    db.close().await;
    let decision = hand.log_in(&server, id).await;

    // Not a final refusal, so the runner tries again.
    assert!(is_refused(&decision, "unavailable"), "{decision}");
}

#[sqlx::test]
async fn a_runner_that_is_too_old_is_shown_after_a_reload(db: PgPool) {
    let newer = data2dash_protocol::version::Versions { min: 2, max: 3 };
    let server = start_with(db, |state| AppState {
        runners: state.runners.clone().with_versions(newer),
        ..state
    })
    .await;
    let owner = Owner::new(&server).await;
    let (_, code) = owner.create().await;

    let decision = Hand::new().pair(&server, &code).await;

    assert!(is_refused(&decision, "update_runner"), "{decision}");
    let runner = &owner.list().await[0];
    assert_eq!(runner["status"], "update_needed");
    assert_eq!(runner["software"], "by hand");
}

#[sqlx::test]
async fn a_runner_cannot_put_control_characters_into_the_list(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (_, code) = owner.create().await;
    let hand = Hand::new();
    let software = format!("1.0\0\n{}", "x".repeat(200));
    let mut opened = Opened::with_software(&server, &software).await;
    let proof = hand.pairing(opened.context(&server), &code);

    assert_eq!(opened.decision(&proof).await["type"], "welcome");

    let runner = until(&owner, |runner| runner["status"] == "online").await;
    assert_eq!(runner["software"], format!("1.0{}", "x".repeat(61)));
    drop(opened);
    // The database took it too.
    let runner = until(&owner, |runner| runner["status"] == "offline").await;
    assert!(runner["software"].as_str().unwrap().starts_with("1.0x"));
}

#[sqlx::test]
async fn a_runner_without_a_code_says_what_to_do(db: PgPool) {
    let server = start(db).await;
    let folder = TestFolder::new();
    let address = format!("http://{}", server.address);
    let address = ServerAddress::parse(&address).unwrap();
    let files = IdentityFiles::open(&folder).unwrap();

    let error = StoredCredentials::load(&address, files, None);

    let error = error.err().unwrap().to_string();
    assert!(error.contains("D2D_PAIRING_CODE"), "{error}");
    let code = PairingCode::parse("0000-0000-0000").unwrap();
    assert_eq!(credentials(&server, &folder, Some(&code)).runner_id(), None);
}
