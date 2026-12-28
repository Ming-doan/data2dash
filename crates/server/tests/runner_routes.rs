//! The API for the runners of an account.

mod runner_support;
mod support;

use axum::http::{Method, StatusCode};
use runner_support::pairing::{Hand, Owner, code, start};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test]
async fn a_runner_is_created_renamed_and_revoked(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let name = json!({ "name": "  Máy tính 1 " });

    let (status, created) = owner.request(Method::POST, "", Some(name)).await;
    assert_eq!(status, StatusCode::CREATED);
    let runner = &created["runner"];
    assert_eq!(runner["name"], "Máy tính 1");
    assert_eq!(runner["status"], "not_paired");
    assert_eq!(runner["keys"], Value::Null);
    assert_eq!(
        runner["pairing_expires_at"],
        created["pairing"]["expires_at"]
    );
    assert_eq!(&owner.list().await[..], std::slice::from_ref(runner));

    let path = format!("/{}", runner["id"].as_str().unwrap());
    let name = json!({ "name": "Server" });
    let (status, renamed) = owner.request(Method::PATCH, &path, Some(name)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["name"], "Server");
    assert_eq!(owner.list().await, [renamed]);

    // A second time is fine, for a browser that missed the answer.
    for _ in 0..2 {
        let (status, _) = owner.request(Method::DELETE, &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert!(owner.list().await.is_empty());
    let name = json!({ "name": "Again" });
    let (status, _) = owner.request(Method::PATCH, &path, Some(name)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let code_path = format!("{path}/pairing-code");
    let (status, _) = owner.request(Method::POST, &code_path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn a_runner_of_another_account_does_not_exist(db: PgPool) {
    let server = start(db).await;
    let (ada, eve) = (Owner::new(&server).await, Owner::new(&server).await);
    let (unpaired, _) = ada.create().await;
    let (paired, code) = ada.create().await;
    assert_eq!(Hand::new().pair(&server, &code).await["type"], "welcome");
    let before = ada.list().await;

    let name = || Some(json!({ "name": "Mine now" }));
    for id in [unpaired, paired, Uuid::now_v7()] {
        for (method, path, body) in [
            (Method::PATCH, format!("/{id}"), name()),
            (Method::DELETE, format!("/{id}"), None),
            (Method::POST, format!("/{id}/pairing-code"), None),
        ] {
            let (status, body) = eve.request(method.clone(), &path, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
            assert_eq!(body["code"], "not_found");
        }
    }

    assert!(eve.list().await.is_empty());
    let names = |runners: &[Value]| -> Vec<Value> {
        let names = runners.iter().map(|it| it["name"].clone());
        names.collect()
    };
    let after = ada.list().await;
    assert_eq!(names(&after), names(&before));
    assert_eq!(after[0], before[0]);
}

#[sqlx::test]
async fn a_new_code_is_only_for_a_runner_that_is_not_paired(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, _) = owner.create().await;
    let path = format!("/{id}/pairing-code");

    let (status, renewed) = owner.request(Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    let decision = Hand::new().pair(&server, &code(&renewed)).await;
    assert_eq!(decision["runner_id"], json!(id));

    let (status, body) = owner.request(Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "runner_already_paired");
}

#[sqlx::test]
async fn names_are_checked(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, _) = owner.create().await;

    for name in ["", "   ", "a\nb", "a\0", &"x".repeat(61)] {
        for (method, path) in [
            (Method::POST, String::new()),
            (Method::PATCH, format!("/{id}")),
        ] {
            let (status, body) = owner
                .request(method, &path, Some(json!({ "name": name })))
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}");
            assert_eq!(body["code"], "runner_name_invalid");
        }
    }
    let longest = json!({ "name": "ế".repeat(60) });
    let (status, _) = owner.request(Method::POST, "", Some(longest)).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[sqlx::test]
async fn an_account_has_a_limit_of_runners(db: PgPool) {
    let server = start(db.clone()).await;
    let (owner, other) = (Owner::new(&server).await, Owner::new(&server).await);
    sqlx::query(
        "INSERT INTO runners (id, account_id, name, pairing_code_hash, pairing_expires_at)
         SELECT gen_random_uuid(), $1, 'x', sha256(number::text::bytea), now()
         FROM generate_series(1, 49) AS number",
    )
    .bind(owner.account_id)
    .execute(&db)
    .await
    .unwrap();
    let (last, _) = owner.create().await;

    let name = || Some(json!({ "name": "One more" }));
    let (status, body) = owner.request(Method::POST, "", name()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "too_many_runners");

    other.create().await;
    owner.revoke(last).await;
    owner.create().await;
}

#[sqlx::test]
async fn new_codes_have_a_limit_for_each_visitor(db: PgPool) {
    let server = start(db).await;
    let owner = Owner::new(&server).await;
    let (id, _) = owner.create().await;
    let path = format!("/{id}/pairing-code");

    let mut limited = 0;
    for _ in 0..25 {
        let (status, body) = owner.request(Method::POST, &path, None).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(body["code"], "rate_limited");
            limited += 1;
        }
    }

    assert!((4..=6).contains(&limited), "{limited}");
    assert_eq!(owner.list().await.len(), 1);
}
