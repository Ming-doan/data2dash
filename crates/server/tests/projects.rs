mod support;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::accounts::{Api, cookie, error, sign_in};
use time::OffsetDateTime;
use uuid::Uuid;

async fn create(api: &Api, session: &str, body: Value) -> (StatusCode, Value) {
    let response = api
        .request(Method::POST, "/api/v1/projects", Some(session), Some(body))
        .await;
    let status = response.status();
    let json = support::json(response).await;
    (status, json)
}

#[sqlx::test]
async fn crud_lifecycle_ordering_and_seed_immutability(db: PgPool) {
    let session = cookie(&Uuid::now_v7().to_string());
    let token = session.strip_prefix("__Host-d2d_session=").unwrap();
    let _user_id = sign_in(&db, token).await;
    let api = Api::new(db);

    let list_empty = api.get("/api/v1/projects", &session).await;
    assert_eq!(list_empty.status(), StatusCode::OK);
    assert_eq!(support::json(list_empty).await, json!([]));

    // Omitted name generates a random Title Case two-word name and 32-char hex gradient seed.
    let (status, first) = create(
        &api,
        &session,
        json!({ "gradient_seed": "00000000000000000000000000000000" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let first_id = Uuid::parse_str(first["id"].as_str().unwrap()).unwrap();
    let first_name = first["name"].as_str().unwrap();
    assert!(first_name.contains(' '), "expected two words: {first_name}");
    let seed = first["gradient_seed"].as_str().unwrap();
    assert_eq!(seed.len(), 32);
    assert_ne!(seed, "00000000000000000000000000000000");
    assert!(
        seed.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(first["runner_id"], json!(null));
    OffsetDateTime::parse(
        first["created_at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();

    // Explicit name is trimmed and supports Unicode.
    let (status, second) = create(&api, &session, json!({ "name": "  Doanh thu Q1  " })).await;
    assert_eq!(status, StatusCode::CREATED);
    let second_id = second["id"].as_str().unwrap().to_owned();
    assert_eq!(second["name"], "Doanh thu Q1");

    // List returns newest first.
    let list_res = api.get("/api/v1/projects", &session).await;
    assert_eq!(list_res.status(), StatusCode::OK);
    let listed = support::json(list_res).await;
    let items = listed.as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], second_id);
    assert_eq!(items[1]["id"], first_id.to_string());

    // GET single project.
    let get_res = api
        .get(&format!("/api/v1/projects/{first_id}"), &session)
        .await;
    assert_eq!(get_res.status(), StatusCode::OK);
    assert_eq!(support::json(get_res).await, first);

    // PATCH empty body is a no-op returning the current project.
    let noop = api
        .request(
            Method::PATCH,
            &format!("/api/v1/projects/{first_id}"),
            Some(&session),
            Some(json!({})),
        )
        .await;
    assert_eq!(noop.status(), StatusCode::OK);
    assert_eq!(support::json(noop).await, first);

    // PATCH renames project while keeping gradient_seed immutable.
    let patched_res = api
        .request(
            Method::PATCH,
            &format!("/api/v1/projects/{first_id}"),
            Some(&session),
            Some(json!({
                "name": "  Renamed Project  ",
                "gradient_seed": "ffffffffffffffffffffffffffffffff"
            })),
        )
        .await;
    assert_eq!(patched_res.status(), StatusCode::OK);
    let patched = support::json(patched_res).await;
    assert_eq!(patched["name"], "Renamed Project");
    assert_eq!(patched["gradient_seed"], seed);

    // DELETE requires exact current name.
    let deleted = api
        .request(
            Method::DELETE,
            &format!("/api/v1/projects/{first_id}"),
            Some(&session),
            Some(json!({ "confirm_name": "Renamed Project" })),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    let after = api
        .get(&format!("/api/v1/projects/{first_id}"), &session)
        .await;
    assert_eq!(error(after).await, (404, "not_found".into()));
}

#[sqlx::test]
async fn stranger_gets_404_on_every_endpoint_and_payload(db: PgPool) {
    let token_a = Uuid::now_v7().to_string();
    let token_b = Uuid::now_v7().to_string();
    let _user_a = sign_in(&db, &token_a).await;
    let _user_b = sign_in(&db, &token_b).await;
    let session_a = cookie(&token_a);
    let session_b = cookie(&token_b);
    let api = Api::new(db);

    let (status, created) = create(&api, &session_a, json!({ "name": "Alpha" })).await;
    assert_eq!(status, StatusCode::CREATED);
    let project_id = created["id"].as_str().unwrap();

    // User B sees an empty list.
    let list_b = api.get("/api/v1/projects", &session_b).await;
    assert_eq!(list_b.status(), StatusCode::OK);
    assert_eq!(support::json(list_b).await, json!([]));

    // GET /{id}
    let get_b = api
        .get(&format!("/api/v1/projects/{project_id}"), &session_b)
        .await;
    assert_eq!(error(get_b).await, (404, "not_found".into()));

    // GET nonexistent
    let get_missing = api
        .get(&format!("/api/v1/projects/{}", Uuid::now_v7()), &session_b)
        .await;
    assert_eq!(error(get_missing).await, (404, "not_found".into()));

    // PATCH /{id} with valid, invalid-name, invalid-runner, and empty payloads
    for body in [
        json!({ "name": "Hijack" }),
        json!({ "name": "" }),
        json!({ "runner_id": Uuid::now_v7() }),
        json!({}),
    ] {
        let res = api
            .request(
                Method::PATCH,
                &format!("/api/v1/projects/{project_id}"),
                Some(&session_b),
                Some(body),
            )
            .await;
        assert_eq!(error(res).await, (404, "not_found".into()));
    }

    // DELETE /{id} with both matching and mismatched confirm_name
    for body in [
        json!({ "confirm_name": "Alpha" }),
        json!({ "confirm_name": "Wrong" }),
    ] {
        let res = api
            .request(
                Method::DELETE,
                &format!("/api/v1/projects/{project_id}"),
                Some(&session_b),
                Some(body),
            )
            .await;
        assert_eq!(error(res).await, (404, "not_found".into()));
    }

    // User A still has the project untouched.
    let get_a = api
        .get(&format!("/api/v1/projects/{project_id}"), &session_a)
        .await;
    assert_eq!(get_a.status(), StatusCode::OK);
    assert_eq!(support::json(get_a).await["name"], "Alpha");
}

#[sqlx::test]
async fn validation_runner_rejection_delete_confirmation_and_cap(db: PgPool) {
    let token = Uuid::now_v7().to_string();
    let user_id = sign_in(&db, &token).await;
    let session = cookie(&token);
    let api = Api::new(db.clone());

    // Invalid names on POST.
    for bad_name in ["", "   ", &"é".repeat(81), "bad\nname", "bad\0name"] {
        let res = api
            .request(
                Method::POST,
                "/api/v1/projects",
                Some(&session),
                Some(json!({ "name": bad_name })),
            )
            .await;
        assert_eq!(error(res).await, (400, "project_name_invalid".into()));
    }

    // Non-null runner_id is rejected before M2-4.
    let bad_runner = api
        .request(
            Method::POST,
            "/api/v1/projects",
            Some(&session),
            Some(json!({ "name": "Valid", "runner_id": Uuid::now_v7() })),
        )
        .await;
    assert_eq!(error(bad_runner).await, (400, "runner_not_found".into()));

    // 80 Unicode scalar values succeeds.
    let eighty = "é".repeat(80);
    let (status, project) = create(&api, &session, json!({ "name": eighty })).await;
    assert_eq!(status, StatusCode::CREATED);
    let project_id = project["id"].as_str().unwrap();

    // Invalid names and non-null runner_id on PATCH.
    for bad_name in ["", "   ", &"a".repeat(81), "line\tbreak"] {
        let res = api
            .request(
                Method::PATCH,
                &format!("/api/v1/projects/{project_id}"),
                Some(&session),
                Some(json!({ "name": bad_name })),
            )
            .await;
        assert_eq!(error(res).await, (400, "project_name_invalid".into()));
    }
    let bad_patch_runner = api
        .request(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(&session),
            Some(json!({ "runner_id": Uuid::now_v7() })),
        )
        .await;
    assert_eq!(
        error(bad_patch_runner).await,
        (400, "runner_not_found".into())
    );

    // PATCH with runner_id: null succeeds.
    let clear_runner = api
        .request(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(&session),
            Some(json!({ "runner_id": null })),
        )
        .await;
    assert_eq!(clear_runner.status(), StatusCode::OK);

    // Rename, then try deleting with the old name -> project_name_mismatch.
    let rename = api
        .request(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}"),
            Some(&session),
            Some(json!({ "name": "Current Name" })),
        )
        .await;
    assert_eq!(rename.status(), StatusCode::OK);

    for wrong in [eighty.as_str(), "current name", " Current Name ", ""] {
        let del = api
            .request(
                Method::DELETE,
                &format!("/api/v1/projects/{project_id}"),
                Some(&session),
                Some(json!({ "confirm_name": wrong })),
            )
            .await;
        assert_eq!(error(del).await, (400, "project_name_mismatch".into()));
    }

    // Project is still there.
    assert_eq!(
        api.get(&format!("/api/v1/projects/{project_id}"), &session)
            .await
            .status(),
        StatusCode::OK
    );

    // Owner cap at 100 projects (1 already exists, insert 98 more, 100th succeeds, 101st fails).
    for i in 0..98 {
        sqlx::query(
            "INSERT INTO projects (id, owner_id, name, gradient_seed) VALUES ($1, $2, $3, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(format!("Project {i}"))
        .bind("0123456789abcdef0123456789abcdef")
        .execute(&db)
        .await
        .unwrap();
    }

    let (hundredth_status, _) = create(&api, &session, json!({ "name": "Hundredth" })).await;
    assert_eq!(hundredth_status, StatusCode::CREATED);

    let too_many = api
        .request(
            Method::POST,
            "/api/v1/projects",
            Some(&session),
            Some(json!({ "name": "One Too Many" })),
        )
        .await;
    assert_eq!(error(too_many).await, (409, "too_many_projects".into()));
}

#[sqlx::test]
async fn deleting_owner_cascades_to_projects(db: PgPool) {
    let token = Uuid::now_v7().to_string();
    let user_id = sign_in(&db, &token).await;
    let session = cookie(&token);
    let api = Api::new(db.clone());

    let (status, _) = create(&api, &session, json!({ "name": "Cascade Me" })).await;
    assert_eq!(status, StatusCode::CREATED);

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&db)
        .await
        .unwrap();

    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM projects WHERE owner_id = $1")
        .bind(user_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}
