//! The rows of a table and the search of the catalog, as the server gives them out.

mod rows_support;
mod runner_support;
mod support;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::http::{Method, StatusCode};
use data2dash_runner::features;
use rows_support::{User, create_project, rows_path, scripted, setup, start_runner};
use runner_support::PATIENCE;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{sync::Notify, time::timeout};
use uuid::Uuid;

use support::folder::TestFolder;

#[sqlx::test]
async fn the_rows_of_a_real_runner_reach_the_browser_as_text(db: PgPool) {
    let setup = setup(db).await;
    let folder = TestFolder::new();
    let _runner = start_runner(&setup, &folder, features::handlers).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;
    let (table_id, ..) = setup.table(&catalog, "orders").await;

    let path = rows_path(setup.project_id, catalog.source_id, table_id);
    let (status, page) = setup
        .owner
        .request(Method::POST, &path, Some(json!({})))
        .await;

    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["columns"][0]["name"], "id");
    assert_eq!(page["columns"][0]["canonical_type"], "int64");
    assert_eq!(page["rows"].as_array().unwrap().len(), 25);
    assert_eq!(page["rows"][0], json!(["1", "row-0"]));
    assert_eq!(page["next"], Value::Null);
    assert_eq!(page["offset_limit_reached"], false);
}

#[sqlx::test]
async fn only_an_owner_or_an_editor_of_the_project_reads_rows(db: PgPool) {
    let setup = setup(db).await;
    let folder = TestFolder::new();
    let _runner = start_runner(&setup, &folder, |_| scripted(Arc::new(Notify::new()))).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;
    let (table_id, ..) = setup.table(&catalog, "orders").await;
    let other_project = create_project(&setup.owner, setup.db(), setup.runner_id).await;
    let other = setup.source(other_project, "memory", "Other").await;
    let (other_table, ..) = setup.table(&other, "secrets").await;
    let editor = setup.member("editor").await;
    let viewer = setup.member("viewer").await;
    let (outsider, _) = User::new(&setup.server).await;

    let path = rows_path(setup.project_id, catalog.source_id, table_id);
    let asked = |user: &User, path: String| {
        let user = User {
            token: user.token.clone(),
            app: user.app.clone(),
            origin: user.origin.clone(),
        };
        async move {
            let (status, body) = user.request(Method::POST, &path, Some(json!({}))).await;
            (status.as_u16(), body["code"].as_str().map(str::to_owned))
        }
    };
    let not_found = (404, Some("not_found".to_owned()));

    assert_eq!(asked(&setup.owner, path.clone()).await, (200, None));
    assert_eq!(asked(&editor, path.clone()).await, (200, None));
    assert_eq!(
        asked(&viewer, path.clone()).await,
        (403, Some("forbidden".to_owned()))
    );
    assert_eq!(asked(&outsider, path.clone()).await, not_found);
    // A source of another project, a table of another source and unknown IDs look the same.
    for (source, table) in [
        (other.source_id, other_table),
        (catalog.source_id, other_table),
        (catalog.source_id, Uuid::now_v7()),
        (Uuid::now_v7(), table_id),
    ] {
        let path = rows_path(setup.project_id, source, table);
        assert_eq!(asked(&editor, path).await, not_found);
    }
    for user in [&viewer, &outsider] {
        let search = format!(
            "/api/v1/projects/{}/catalog-search?search=ord",
            setup.project_id
        );
        let (status, _) = user.get(&search).await;
        assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND);
    }
}

#[sqlx::test]
async fn sorting_takes_only_an_indexed_column_of_the_table(db: PgPool) {
    let setup = setup(db).await;
    let folder = TestFolder::new();
    let _runner = start_runner(&setup, &folder, |_| scripted(Arc::new(Notify::new()))).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;
    let (table_id, id, label) = setup.table(&catalog, "orders").await;
    let (_, foreign_id, _) = setup.table(&catalog, "customers").await;
    let path = rows_path(setup.project_id, catalog.source_id, table_id);

    let sorted = json!({ "sort": { "column_id": id, "direction": "desc" }, "cursor": "marker" });
    let (status, page) = setup.owner.request(Method::POST, &path, Some(sorted)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        page["rows"][0],
        json!([["id", true], "marker", "memory", "public"])
    );

    for column_id in [label, foreign_id, Uuid::now_v7()] {
        let body = json!({ "sort": { "column_id": column_id, "direction": "asc" } });
        let (status, error) = setup.owner.request(Method::POST, &path, Some(body)).await;
        assert_eq!(
            (status.as_u16(), error["code"].as_str()),
            (400, Some("sort_not_allowed"))
        );
    }

    let long = json!({ "cursor": "x".repeat(200 * 1024) });
    let (status, error) = setup.owner.request(Method::POST, &path, Some(long)).await;
    assert_eq!(
        (status.as_u16(), error["code"].as_str()),
        (400, Some("preview_cursor_invalid"))
    );
}

#[sqlx::test]
async fn each_failure_has_its_own_code_and_holds_no_text_of_the_runner(db: PgPool) {
    let setup = setup(db).await;
    let folder = TestFolder::new();
    let _runner = start_runner(&setup, &folder, |_| scripted(Arc::new(Notify::new()))).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;

    for (failure, status, code) in [
        ("table_not_found", 409, "preview_table_gone"),
        ("permission_denied", 403, "preview_no_right"),
        ("query_timeout", 504, "preview_timeout"),
        ("network_unreachable", 502, "preview_unreachable"),
        ("authentication_failed", 502, "preview_login_failed"),
        ("tls_error", 502, "preview_tls_failed"),
        ("corrupted_file", 502, "preview_file_unreadable"),
        ("preview_cursor_invalid", 400, "preview_cursor_invalid"),
        ("source_secret_required", 400, "source_secret_required"),
        ("sort_not_allowed", 400, "sort_not_allowed"),
        ("internal", 502, "preview_failed"),
        ("something_new", 502, "runner_error"),
    ] {
        let (table_id, ..) = setup.table(&catalog, &format!("fail:{failure}")).await;
        let path = rows_path(setup.project_id, catalog.source_id, table_id);
        let (found, body) = setup
            .owner
            .request(Method::POST, &path, Some(json!({})))
            .await;
        assert_eq!(
            (found.as_u16(), body["code"].as_str()),
            (status, Some(code)),
            "{failure}"
        );
        assert!(!body.to_string().contains("4711"), "{body}");
    }
}

#[sqlx::test]
async fn an_offline_runner_is_said_and_the_tree_still_answers(db: PgPool) {
    let setup = setup(db).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;
    let (table_id, ..) = setup.table(&catalog, "wait").await;
    let base = format!(
        "/api/v1/projects/{}/sources/{}",
        setup.project_id, catalog.source_id
    );
    let path = rows_path(setup.project_id, catalog.source_id, table_id);
    let offline = (503, Some("runner_offline"));
    let started = Arc::new(Notify::new());
    let folder = TestFolder::new();
    let runner = start_runner(&setup, &folder, |_| scripted(started.clone())).await;

    // It goes away while a page is read.
    let going = async {
        timeout(PATIENCE, started.notified())
            .await
            .expect("the runner is asked");
        drop(runner);
    };
    let ((status, body), ()) = tokio::join!(
        setup.owner.request(Method::POST, &path, Some(json!({}))),
        going
    );
    assert_eq!((status.as_u16(), body["code"].as_str()), offline);

    // And while it is away, the tree is still there.
    let (status, body) = setup
        .owner
        .request(Method::POST, &path, Some(json!({})))
        .await;
    assert_eq!((status.as_u16(), body["code"].as_str()), offline);
    for read in [
        format!("{base}/schemas"),
        format!("{base}/tables"),
        format!("{base}/tables/{table_id}"),
        format!("{base}/tables/{table_id}/columns"),
    ] {
        let (status, body) = setup.owner.get(&read).await;
        assert_eq!(status, StatusCode::OK, "{read}: {body}");
    }
}

#[sqlx::test]
async fn search_finds_tables_and_columns_among_five_thousand(db: PgPool) {
    let setup = setup(db).await;
    let catalog = setup.source(setup.project_id, "memory", "Warehouse").await;
    sqlx::query(
        "INSERT INTO catalog_tables (id, source_id, schema_id, name, kind)
         SELECT gen_random_uuid(), $1, $2, 'table_' || lpad(n::text, 4, '0'), 'table'
         FROM generate_series(1, 5000) n",
    )
    .bind(catalog.source_id)
    .bind(catalog.schema_id)
    .execute(setup.db())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO catalog_columns (id, table_id, name, ordinal_position, data_type,
             canonical_type, nullable, is_primary_key, is_indexed)
         SELECT gen_random_uuid(), t.id, 'column_' || n, n, 'text', 'text', true, false, false
         FROM catalog_tables t CROSS JOIN generate_series(1, 20) n",
    )
    .execute(setup.db())
    .await
    .unwrap();
    setup.table(&catalog, "100%_sure").await;
    let other_project = create_project(&setup.owner, setup.db(), setup.runner_id).await;
    let other = setup.source(other_project, "memory", "Other").await;
    setup.table(&other, "table_9999_elsewhere").await;
    let search = |text: &str| {
        format!(
            "/api/v1/projects/{}/catalog-search?search={text}",
            setup.project_id
        )
    };

    let clock = Instant::now();
    let (status, found) = setup.owner.get(&search("table_4999")).await;
    let took = clock.elapsed();
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["matches"].as_array().unwrap().len(), 1);
    assert_eq!(found["matches"][0]["table_name"], "table_4999");
    assert_eq!(found["more"], false);
    assert!(took < Duration::from_secs(2), "{took:?}");

    let clock = Instant::now();
    let (_, many) = setup.owner.get(&search("column_7")).await;
    println!(
        "search of 100,000 columns: {:?}, of names: {took:?}",
        clock.elapsed()
    );
    assert_eq!(many["matches"].as_array().unwrap().len(), 200);
    assert_eq!(many["more"], true);
    assert_eq!(many["matches"][0]["column_name"], "column_7");

    // The signs of a pattern stand for themselves, and another project is not searched.
    let (_, literal) = setup.owner.get(&search("0%25_s")).await;
    assert_eq!(literal["matches"].as_array().unwrap().len(), 1);
    let (_, elsewhere) = setup.owner.get(&search("elsewhere")).await;
    assert_eq!(elsewhere["matches"], json!([]));
    let (_, empty) = setup.owner.get(&search("%20")).await;
    assert_eq!(empty["matches"], json!([]));
}
