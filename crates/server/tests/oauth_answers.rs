//! A provider whose answers are too large, too slow or a redirect gets nobody in.

mod support;

use std::time::{Duration, Instant};

use futures_util::future::join_all;
use sqlx::PgPool;
use support::{
    accounts::new_address,
    oauth::{self, count, login},
    provider::{Fault, Person},
};

/// Every endpoint whose answer the server reads.
const ENDPOINTS: [(&str, &str); 5] = [
    ("google", "token"),
    ("google", "userinfo"),
    ("github", "token"),
    ("github", "user"),
    ("github", "emails"),
];
/// The largest answer that is read.
const LIMIT: usize = 64 * 1024;
const FAILED: &str = "/login?error=oauth_failed";

/// Logs in at a provider whose `endpoint` has `fault`, and returns the page it ends on.
async fn page_with(db: &PgPool, provider: &str, endpoint: &str, fault: Fault) -> String {
    let (api, fake) = oauth::setup(db.clone()).await;
    fake.fault(endpoint, fault);
    let person = Person::new(&new_address());
    login(&api, &fake, provider, &person).await.page()
}

#[sqlx::test]
async fn an_answer_up_to_the_limit_is_read(db: PgPool) {
    for (provider, endpoint) in ENDPOINTS {
        let fault = Fault::Padded { bytes: LIMIT };

        let page = page_with(&db, provider, endpoint, fault).await;

        assert_eq!(page, "/app", "{provider} {endpoint}");
    }
}

#[sqlx::test]
async fn a_larger_answer_is_refused(db: PgPool) {
    for (provider, endpoint) in ENDPOINTS {
        for (what, fault) in [
            ("with its length", Fault::Padded { bytes: LIMIT + 1 }),
            ("compressed", Fault::Compressed { bytes: 4 * LIMIT }),
            ("without a length or an end", Fault::Endless),
        ] {
            let started = Instant::now();

            let page = page_with(&db, provider, endpoint, fault).await;

            assert_eq!(page, FAILED, "{provider} {endpoint} {what}");
            // It stops at the limit, not at the time limit.
            assert!(started.elapsed() < Duration::from_secs(5), "{what}");
        }
    }
    assert_eq!(count(&db, "users").await, 0);
}

#[sqlx::test]
async fn the_time_limit_covers_the_whole_answer(db: PgPool) {
    let started = Instant::now();

    // All at once, because each one takes the whole time limit.
    let pages = join_all(
        ENDPOINTS.map(|(provider, endpoint)| page_with(&db, provider, endpoint, Fault::Stalled)),
    )
    .await;

    assert_eq!(pages, [FAILED; 5]);
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(10)..Duration::from_secs(20)).contains(&waited),
        "{waited:?}"
    );
    assert_eq!(count(&db, "users").await, 0);
}

#[sqlx::test]
async fn a_redirect_is_no_answer(db: PgPool) {
    for (provider, endpoint) in ENDPOINTS {
        let page = page_with(&db, provider, endpoint, Fault::Redirected).await;

        assert_eq!(page, FAILED, "{provider} {endpoint}");
    }
    assert_eq!(count(&db, "users").await, 0);
}
