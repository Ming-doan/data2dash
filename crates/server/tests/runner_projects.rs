//! The runners of an account and the projects that use them.

mod runner_support;
mod support;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use data2dash_server::app;
use runner_support::{
    PATIENCE, TestServer,
    browser::{self, next_event},
    pairing::{Hand, Owner, run, start},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::folder::TestFolder;
use tokio::time::timeout;
use uuid::Uuid;

async fn paired(server: &TestServer, owner: &Owner) -> Uuid {
    let (id, code) = owner.create().await;
    assert_eq!(Hand::new().pair(server, &code).await["type"], "welcome");
    id
}

/// One request for `/api/v1/projects{path}` as the web app of `owner` sends it.
async fn projects(
    server: &TestServer,
    owner: &Owner,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let app = app::router(server.state.clone());
    let request = axum::http::Request::builder()
        .method(method)
        .uri(format!("/api/v1/projects{path}"))
        .header("origin", &server.state.config.public_origin)
        .header("cookie", format!("d2d_session={}", owner.token))
        .header("content-type", "application/json")
        .body(body.map_or_else(Default::default, |body| body.to_string().into()))
        .unwrap();
    let answer = support::send(&app, "198.51.100.7", request).await;
    let status = answer.status();
    let text = support::text(answer).await;
    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, body)
}

async fn create_project(
    server: &TestServer,
    owner: &Owner,
    name: &str,
    runner: Option<Uuid>,
) -> Value {
    let body = json!({ "name": name, "runner_id": runner });
    let (status, project) = projects(server, owner, Method::POST, "", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{project}");
    project
}

async fn attach(server: &TestServer, owner: &Owner, project: &Value, runner: Value) -> Value {
    let path = format!("/{}", project["id"].as_str().unwrap());
    let body = json!({ "runner_id": runner });
    let (status, answer) = projects(server, owner, Method::PATCH, &path, Some(body)).await;
    if status == StatusCode::OK {
        answer
    } else {
        json!([status.as_u16(), answer["code"]])
    }
}

fn project_names(runners: &[Value], id: Uuid) -> Vec<String> {
    let runner = runners.iter().find(|it| it["id"] == json!(id)).unwrap();
    let projects = runner["projects"].as_array().unwrap().iter();
    projects
        .map(|it| it["name"].as_str().unwrap().to_owned())
        .collect()
}

#[sqlx::test]
async fn a_project_takes_only_a_paired_runner_of_its_owner(db: PgPool) {
    let server = start(db).await;
    let (ada, eve) = (Owner::new(&server).await, Owner::new(&server).await);
    let mine = paired(&server, &ada).await;
    let (unpaired, _) = ada.create().await;
    let theirs = paired(&server, &eve).await;
    let revoked = paired(&server, &ada).await;
    assert_eq!(ada.revoke(revoked).await, StatusCode::NO_CONTENT);

    let project = create_project(&server, &ada, "Sales", None).await;
    for id in [unpaired, theirs, revoked, Uuid::now_v7()] {
        let body = json!({ "name": "No", "runner_id": id });
        let (status, answer) = projects(&server, &ada, Method::POST, "", Some(body)).await;
        assert_eq!(
            (status, &answer["code"]),
            (StatusCode::BAD_REQUEST, &json!("runner_not_found"))
        );
        let refused = attach(&server, &ada, &project, json!(id)).await;
        assert_eq!(refused, json!([400, "runner_not_found"]));
    }
    let (_, all) = projects(&server, &ada, Method::GET, "", None).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "no project was added");

    let chosen = create_project(&server, &ada, "Stock", Some(mine)).await;
    assert_eq!(chosen["runner_id"], json!(mine));
    let attached = attach(&server, &ada, &project, json!(mine)).await;
    assert_eq!(attached["runner_id"], json!(mine));
}

#[sqlx::test]
async fn only_the_account_of_a_runner_sees_it_and_the_projects_that_use_it(db: PgPool) {
    let server = start(db.clone()).await;
    let (ada, eve) = (Owner::new(&server).await, Owner::new(&server).await);
    let runner = paired(&server, &ada).await;
    let other = paired(&server, &ada).await;
    let stock = create_project(&server, &ada, "Stock", Some(runner)).await;
    create_project(&server, &ada, "Sales", Some(runner)).await;
    create_project(&server, &ada, "Unrelated", None).await;
    // Eve may edit the project, and still learns nothing about the runner behind it.
    sqlx::query(
        "INSERT INTO project_members (id, project_id, user_id, role)
         VALUES ($1, $2, $3, 'editor')",
    )
    .bind(Uuid::now_v7())
    .bind(stock["id"].as_str().unwrap().parse::<Uuid>().unwrap())
    .bind(eve.account_id)
    .execute(&db)
    .await
    .unwrap();

    let runners = ada.list().await;
    assert_eq!(project_names(&runners, runner), ["Sales", "Stock"]);
    assert_eq!(project_names(&runners, other), [] as [&str; 0]);
    assert!(eve.list().await.is_empty());
    let path = format!("/{runner}");
    let name = Some(json!({ "name": "Mine now" }));
    let (status, _) = eve.request(Method::PATCH, &path, name).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let name = Some(json!({ "name": "Server" }));
    let (_, renamed) = ada.request(Method::PATCH, &path, name).await;
    assert_eq!(project_names(&[renamed], runner), ["Sales", "Stock"]);
}

#[sqlx::test]
async fn a_revoke_takes_the_runner_from_its_projects(db: PgPool) {
    let server = start(db).await;
    let ada = Owner::new(&server).await;
    let gone = paired(&server, &ada).await;
    let stays = paired(&server, &ada).await;
    let first = create_project(&server, &ada, "Stock", Some(gone)).await;
    let second = create_project(&server, &ada, "Sales", Some(stays)).await;

    assert_eq!(ada.revoke(gone).await, StatusCode::NO_CONTENT);
    let runner_of = async |project: &Value| {
        let path = format!("/{}", project["id"].as_str().unwrap());
        let (_, found) = projects(&server, &ada, Method::GET, &path, None).await;
        found["runner_id"].clone()
    };
    assert_eq!(runner_of(&first).await, Value::Null);
    assert_eq!(runner_of(&second).await, json!(stays));
}

#[sqlx::test]
async fn a_runner_that_holds_sources_is_not_swapped(db: PgPool) {
    let server = start(db.clone()).await;
    let ada = Owner::new(&server).await;
    let holder = paired(&server, &ada).await;
    let other = paired(&server, &ada).await;
    let project = create_project(&server, &ada, "Stock", Some(holder)).await;
    let project_id: Uuid = project["id"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "INSERT INTO sources (id, project_id, runner_id, name, kind)
         VALUES ($1, $2, $3, 'Shop', 'memory')",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(holder)
    .execute(&db)
    .await
    .unwrap();

    let refused = json!([409, "project_runner_in_use"]);
    assert_eq!(attach(&server, &ada, &project, json!(other)).await, refused);
    assert_eq!(attach(&server, &ada, &project, Value::Null).await, refused);
    let same = attach(&server, &ada, &project, json!(holder)).await;
    assert_eq!(same["runner_id"], json!(holder));

    // The sources of a revoked runner are lost, so the project can start again.
    assert_eq!(ada.revoke(holder).await, StatusCode::NO_CONTENT);
    let moved = attach(&server, &ada, &project, json!(other)).await;
    assert_eq!(moved["runner_id"], json!(other));
}

#[sqlx::test]
async fn a_new_code_says_how_long_it_works(db: PgPool) {
    let server = start(db).await;
    let ada = Owner::new(&server).await;
    let name = Some(json!({ "name": "Laptop" }));
    let (_, created) = ada.request(Method::POST, "", name).await;
    assert_eq!(created["pairing"]["expires_in_seconds"], 600);
    let path = format!(
        "/{}/pairing-code",
        created["runner"]["id"].as_str().unwrap()
    );
    let (_, renewed) = ada.request(Method::POST, &path, None).await;
    assert_eq!(renewed["expires_in_seconds"], 600);
}

#[sqlx::test]
async fn the_guide_names_the_commands_of_the_installers(db: PgPool) {
    let server = start(db).await;
    let ada = Owner::new(&server).await;
    let origin = server.state.config.public_origin.clone();

    let (status, guide) = ada.request(Method::GET, "/install-guide", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(guide["server_url"], json!(origin));
    assert_eq!(guide["has_runner_image"], false);

    // Each installer names its own line in its help.
    let app = app::router(server.state.clone());
    for (line, script, help) in [
        (
            "shell",
            "/install.sh",
            "curl -fsSL $SERVER_URL/install.sh | sh",
        ),
        (
            "powershell",
            "/install.ps1",
            "irm $ServerUrl/install.ps1 | iex",
        ),
    ] {
        let text = support::text(support::get(&app, script).await).await;
        assert!(text.contains(help), "{script}");
        assert!(text.contains(&origin), "{script} has another address");
        let filled = help
            .replace("$SERVER_URL", &origin)
            .replace("$ServerUrl", &origin);
        assert_eq!(guide[line], json!(filled));
    }
}

/// The browser hears within 5 seconds that a runner came or went, and the list is current then.
#[sqlx::test]
async fn the_browser_hears_of_a_runner_within_5_seconds(db: PgPool) {
    let server = start(db).await;
    let ada = Owner::new(&server).await;
    let (id, code) = ada.create().await;
    let mut events = browser::open_as(&server, &ada.token).await;
    let folder = TestFolder::new();

    let started = Instant::now();
    let runner = run(&server, &folder, Some(&code));
    let event = timeout(PATIENCE, next_event(&mut events)).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        event,
        json!({ "type": "runner_status", "runner_id": id, "status": "online" })
    );
    let online = &ada.list().await[0];
    assert_eq!(online["status"], "online");
    assert_eq!(online["software"], env!("CARGO_PKG_VERSION"));
    let connected_at = online["last_seen_at"].clone();

    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(runner);
    let event = timeout(PATIENCE, next_event(&mut events)).await.unwrap();
    assert_eq!(event["status"], "offline");
    let offline = &ada.list().await[0];
    assert_eq!(offline["status"], "offline");
    assert_ne!(offline["last_seen_at"], connected_at);
}
