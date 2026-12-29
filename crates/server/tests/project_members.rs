//! End-to-end backend tests for project members, roles, invitations, limits, live revocation,
//! and account deletion rules.

mod support;

use std::time::Duration;

use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use data2dash_server::{features::projects::ProjectPermission, state::AppState};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use support::{
    accounts::{Api, PASSWORD, error, new_address},
    mail,
};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue as WsHeaderValue},
};
use uuid::Uuid;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PATIENCE: Duration = Duration::from_secs(5);

async fn connect_ws(server: &support::Server, cookie: &str) -> Socket {
    let mut request = format!("ws://{}/ws/app", server.address)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", WsHeaderValue::from_static(support::PUBLIC_URL));
    request
        .headers_mut()
        .insert("cookie", WsHeaderValue::from_str(cookie).unwrap());
    connect_async(request).await.unwrap().0
}

async fn next_non_heartbeat(socket: &mut Socket, wait: Duration) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match timeout(remaining, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let parsed: Value = serde_json::from_str(&text).unwrap();
                if parsed["type"] != "heartbeat" {
                    return Some(parsed);
                }
            }
            Ok(Some(Ok(_))) => continue,
            _ => return None,
        }
    }
}

async fn create_project(api: &Api, session: &str, name: &str) -> Uuid {
    let res = api
        .request(
            Method::POST,
            "/api/v1/projects",
            Some(session),
            Some(json!({ "name": name })),
        )
        .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    support::json(res).await["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

async fn invite_and_token(
    api: &Api,
    session: &str,
    project_id: Uuid,
    email: &str,
    role: &str,
    accept_language: Option<&str>,
) -> (Value, String) {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/projects/{project_id}/invitations"))
        .header(header::ORIGIN, support::PUBLIC_URL)
        .header(header::COOKIE, session)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(lang) = accept_language {
        req = req.header(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_str(lang).unwrap(),
        );
    }
    let body = json!({ "email": email, "role": role }).to_string();
    let res = support::send(
        &api.app,
        "198.18.99.1",
        req.body(axum::body::Body::from(body)).unwrap(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let json = support::json(res).await;
    api.settled().await;
    let msg = mail::wait_for(email).await;
    let token = msg.token("invite");
    (json, token)
}

#[sqlx::test]
async fn invitation_token_is_hashed_single_use_7_days_and_localized(db: PgPool) {
    let api = Api::new(db.clone());
    let owner_email = new_address();
    let editor_email = new_address();
    let vi_email = new_address();
    api.account(&owner_email, PASSWORD).await;
    api.account(&editor_email, PASSWORD).await;
    api.account(&vi_email, PASSWORD).await;

    let owner_session = api.login(&owner_email, PASSWORD).await;
    let editor_session = api.login(&editor_email, PASSWORD).await;
    let vi_session = api.login(&vi_email, PASSWORD).await;

    // Owner sets display name; editor does not yet.
    let _ = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&owner_session),
            Some(json!({ "display_name": "Project Owner" })),
        )
        .await;

    let project_id = create_project(&api, &owner_session, "Shared Analytics").await;

    // Invite in English.
    let (inv_en, token_en) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &editor_email,
        "editor",
        Some("en"),
    )
    .await;
    let inv_id: Uuid = inv_en["id"].as_str().unwrap().parse().unwrap();

    // Token stored hashed in DB, not raw.
    let stored_hash: Vec<u8> =
        sqlx::query_scalar("SELECT token_hash FROM project_invitations WHERE id = $1")
            .bind(inv_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(stored_hash, Sha256::digest(token_en.as_bytes()).to_vec());
    assert_ne!(stored_hash, token_en.as_bytes());

    let mail_en = &mail::inbox(&editor_email).await[0];
    assert_eq!(mail_en.subject, "You are invited to a Data2Dash project");
    assert!(mail_en.text.contains("/invite#token="));

    // Resend rotates token and invalidates the old link.
    let resend_res = api
        .request(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/invitations/{inv_id}/resend"),
            Some(&owner_session),
            None,
        )
        .await;
    assert_eq!(resend_res.status(), StatusCode::OK);
    api.settled().await;
    let fresh_token = mail::inbox(&editor_email).await[0].token("invite");
    assert_ne!(fresh_token, token_en);

    // Old token fails.
    let old_accept = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&editor_session),
            Some(json!({ "token": token_en })),
        )
        .await;
    assert_eq!(error(old_accept).await, (400, "link_invalid".into()));

    // Fresh token succeeds once.
    let accept_ok = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&editor_session),
            Some(json!({ "token": fresh_token })),
        )
        .await;
    assert_eq!(accept_ok.status(), StatusCode::OK);
    assert_eq!(
        support::json(accept_ok).await,
        json!({ "project_id": project_id, "role": "editor" })
    );

    // Second use fails.
    let accept_again = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&editor_session),
            Some(json!({ "token": fresh_token })),
        )
        .await;
    assert_eq!(error(accept_again).await, (400, "link_invalid".into()));

    // Vietnamese email when Accept-Language is vi (and check 7-day expiry).
    let (inv_vi, token_vi) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &vi_email,
        "viewer",
        Some("vi"),
    )
    .await;
    let mail_vi = &mail::inbox(&vi_email).await[0];
    assert_eq!(mail_vi.subject, "Bạn được mời tham gia dự án Data2Dash");
    assert!(mail_vi.text.contains("7 ngày"));

    let inv_vi_id: Uuid = inv_vi["id"].as_str().unwrap().parse().unwrap();
    // Move expires_at past 7 days -> expired link is refused.
    sqlx::query(
        "UPDATE project_invitations SET expires_at = now() - interval '1 second' WHERE id = $1",
    )
    .bind(inv_vi_id)
    .execute(&db)
    .await
    .unwrap();
    let expired_res = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&vi_session),
            Some(json!({ "token": token_vi })),
        )
        .await;
    assert_eq!(error(expired_res).await, (400, "link_invalid".into()));

    // Withdraw an invitation -> link no longer works.
    let (inv_w, token_w) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &vi_email,
        "viewer",
        Some("en"),
    )
    .await;
    let inv_w_id: Uuid = inv_w["id"].as_str().unwrap().parse().unwrap();
    let withdraw_res = api
        .request(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/invitations/{inv_w_id}"),
            Some(&owner_session),
            None,
        )
        .await;
    assert_eq!(withdraw_res.status(), StatusCode::NO_CONTENT);
    let withdrawn_accept = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&vi_session),
            Some(json!({ "token": token_w })),
        )
        .await;
    assert_eq!(error(withdrawn_accept).await, (400, "link_invalid".into()));
}

#[sqlx::test]
async fn wrong_email_cannot_accept_and_accept_never_reveals_whether_other_address_has_account(
    db: PgPool,
) {
    let api = Api::new(db.clone());
    let owner_email = new_address();
    let bob_existing = new_address();
    let carol_nonexistent = new_address();
    let attacker_email = new_address();
    api.account(&owner_email, PASSWORD).await;
    api.account(&bob_existing, PASSWORD).await;
    api.account(&attacker_email, PASSWORD).await;

    let owner_session = api.login(&owner_email, PASSWORD).await;
    let attacker_session = api.login(&attacker_email, PASSWORD).await;
    let bob_session = api.login(&bob_existing, PASSWORD).await;

    let project_id = create_project(&api, &owner_session, "Privacy Check").await;

    // Invite existing account and non-existent account.
    let (_, token_existing) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &bob_existing,
        "editor",
        None,
    )
    .await;
    let (_, token_missing) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &carol_nonexistent,
        "editor",
        None,
    )
    .await;

    // Attacker tries both tokens -> identical 403 error, revealing nothing about account existence.
    let res_existing = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&attacker_session),
            Some(json!({ "token": token_existing })),
        )
        .await;
    let res_missing = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&attacker_session),
            Some(json!({ "token": token_missing })),
        )
        .await;
    assert_eq!(res_existing.status(), StatusCode::FORBIDDEN);
    assert_eq!(res_missing.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        support::json(res_existing).await,
        support::json(res_missing).await
    );

    // Token was NOT consumed by the mismatch; Bob can still accept with his verified email.
    let bob_accept = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&bob_session),
            Some(json!({ "token": token_existing })),
        )
        .await;
    assert_eq!(bob_accept.status(), StatusCode::OK);

    // Unverified address cannot accept even if a session row existed.
    let unverified_token = Uuid::now_v7().to_string();
    let unverified_id = Uuid::now_v7();
    sqlx::query("INSERT INTO users (id, email) VALUES ($1, $2)")
        .bind(unverified_id)
        .bind(&carol_nonexistent)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, user_agent, expires_at)
         VALUES ($1, $2, $3, 'test', now() + interval '1 day')",
    )
    .bind(Uuid::now_v7())
    .bind(unverified_id)
    .bind(Sha256::digest(unverified_token.as_bytes()).to_vec())
    .execute(&db)
    .await
    .unwrap();
    let unverified_accept = api
        .request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&support::accounts::cookie(&unverified_token)),
            Some(json!({ "token": token_missing })),
        )
        .await;
    assert_eq!(
        error(unverified_accept).await,
        (403, "invitation_email_mismatch".into())
    );
}

#[sqlx::test]
async fn parallel_accepts_give_one_membership_and_enforce_configured_member_limit(db: PgPool) {
    let config = support::config(&[("D2D_PROJECT_MEMBERS_MAX", "3")]);
    let api = Api::with(AppState::new(db.clone(), config));

    let owner_email = new_address();
    let user_a_email = new_address();
    let user_b_email = new_address();
    let user_c_email = new_address();
    for email in [&owner_email, &user_a_email, &user_b_email, &user_c_email] {
        api.account(email, PASSWORD).await;
    }

    let owner_session = api.login(&owner_email, PASSWORD).await;
    let session_a = api.login(&user_a_email, PASSWORD).await;
    let session_b = api.login(&user_b_email, PASSWORD).await;
    let session_c = api.login(&user_c_email, PASSWORD).await;

    let project_id = create_project(&api, &owner_session, "Capped Team").await;

    // 1. Two parallel accepts of the SAME token produce 1 membership.
    let (_, token_a) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &user_a_email,
        "editor",
        None,
    )
    .await;
    let (res_1, res_2) = tokio::join!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&session_a),
            Some(json!({ "token": token_a })),
        ),
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&session_a),
            Some(json!({ "token": token_a })),
        ),
    );
    let statuses = [res_1.status(), res_2.status()];
    assert!(
        statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::BAD_REQUEST),
        "expected one 200 and one 400, got {statuses:?}"
    );
    let count_after_a: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project_members WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(count_after_a, 2);

    // 2. Project is at 2/3 members. Send two pending invites; accept both in parallel.
    let (_, token_b) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &user_b_email,
        "viewer",
        None,
    )
    .await;
    let (_, token_c) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &user_c_email,
        "viewer",
        None,
    )
    .await;

    let (accept_b, accept_c) = tokio::join!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&session_b),
            Some(json!({ "token": token_b })),
        ),
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&session_c),
            Some(json!({ "token": token_c })),
        ),
    );
    let pair = [accept_b.status(), accept_c.status()];
    assert!(
        pair.contains(&StatusCode::OK) && pair.contains(&StatusCode::CONFLICT),
        "expected one 200 and one 409, got {pair:?}"
    );
    let final_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project_members WHERE project_id = $1")
            .bind(project_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(final_count, 3);

    // 3. Inviting a 4th user while full returns 409 project_member_limit_reached.
    let extra_email = new_address();
    let full_res = api
        .request(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/invitations"),
            Some(&owner_session),
            Some(json!({ "email": extra_email, "role": "viewer" })),
        )
        .await;
    assert_eq!(
        error(full_res).await,
        (409, "project_member_limit_reached".into())
    );
}

#[sqlx::test]
async fn only_owner_sees_emails_and_shared_projects_show_role_and_owner_name(db: PgPool) {
    let api = Api::new(db);
    let owner_email = new_address();
    let editor_email = new_address();
    let viewer_email = new_address();
    for email in [&owner_email, &editor_email, &viewer_email] {
        api.account(email, PASSWORD).await;
    }

    let owner_session = api.login(&owner_email, PASSWORD).await;
    let editor_session = api.login(&editor_email, PASSWORD).await;
    let viewer_session = api.login(&viewer_email, PASSWORD).await;

    let _ = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&owner_session),
            Some(json!({ "display_name": "Ada Owner" })),
        )
        .await;
    let _ = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&editor_session),
            Some(json!({ "display_name": "Bob Editor" })),
        )
        .await;

    let project_id = create_project(&api, &owner_session, "Visibility Project").await;
    let (_, tok_ed) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &editor_email,
        "editor",
        None,
    )
    .await;
    let (_, tok_vw) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &viewer_email,
        "viewer",
        None,
    )
    .await;

    assert_eq!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&editor_session),
            Some(json!({ "token": tok_ed })),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&viewer_session),
            Some(json!({ "token": tok_vw })),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Editor and viewer see role and owner_name on project grid, never owner's email.
    for (session, expected_role) in [(&editor_session, "editor"), (&viewer_session, "viewer")] {
        let list = support::json(api.get("/api/v1/projects", session).await).await;
        let item = &list.as_array().unwrap()[0];
        assert_eq!(item["role"], expected_role);
        assert_eq!(item["owner_name"], "Ada Owner");
        assert_eq!(item["member_count"], 3);

        let members = support::json(
            api.get(&format!("/api/v1/projects/{project_id}/members"), session)
                .await,
        )
        .await;
        for m in members.as_array().unwrap() {
            assert_eq!(
                m["email"],
                Value::Null,
                "non-owner {expected_role} must not see emails: {m}"
            );
        }
    }

    // Owner sees all emails on /members.
    let owner_members = support::json(
        api.get(
            &format!("/api/v1/projects/{project_id}/members"),
            &owner_session,
        )
        .await,
    )
    .await;
    let emails: Vec<_> = owner_members
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["email"].as_str().unwrap().to_owned())
        .collect();
    assert!(emails.contains(&owner_email));
    assert!(emails.contains(&editor_email));
    assert!(emails.contains(&viewer_email));
}

#[sqlx::test]
async fn role_change_and_removal_stop_open_ws_project_events_within_5_seconds(db: PgPool) {
    let api = Api::new(db.clone());
    let owner_email = new_address();
    let member_email = new_address();
    api.account(&owner_email, PASSWORD).await;
    api.account(&member_email, PASSWORD).await;

    let owner_session = api.login(&owner_email, PASSWORD).await;
    let member_session = api.login(&member_email, PASSWORD).await;

    let project_id = create_project(&api, &owner_session, "Live Revocation").await;
    let (_, token) = invite_and_token(
        &api,
        &owner_session,
        project_id,
        &member_email,
        "editor",
        None,
    )
    .await;
    assert_eq!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&member_session),
            Some(json!({ "token": token })),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let members = support::json(
        api.get(
            &format!("/api/v1/projects/{project_id}/members"),
            &owner_session,
        )
        .await,
    )
    .await;
    let member_id = members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "editor")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let server = support::start(api.state.clone()).await;
    let mut owner_ws = connect_ws(&server, &owner_session).await;
    let mut member_ws = connect_ws(&server, &member_session).await;

    let emit_discovery = || async {
        server
            .state
            .live
            .publish_project(
                &db,
                project_id,
                ProjectPermission::BrowseSources,
                &json!({
                    "type": "source_discovery",
                    "project_id": project_id,
                    "source_id": Uuid::now_v7(),
                    "status": "running",
                    "tables_discovered": 1
                }),
            )
            .await;
    };

    // As editor, member receives source_discovery.
    emit_discovery().await;
    assert_eq!(
        next_non_heartbeat(&mut owner_ws, PATIENCE).await.unwrap()["type"],
        "source_discovery"
    );
    assert_eq!(
        next_non_heartbeat(&mut member_ws, PATIENCE).await.unwrap()["type"],
        "source_discovery"
    );

    // 1. Downgrade editor -> viewer: open socket receives project_access_changed and stops receiving source_discovery.
    let downgrade = api
        .request(
            Method::PATCH,
            &format!("/api/v1/projects/{project_id}/members/{member_id}"),
            Some(&owner_session),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(downgrade.status(), StatusCode::OK);

    let access_evt = next_non_heartbeat(&mut member_ws, PATIENCE).await.unwrap();
    assert_eq!(access_evt["type"], "project_access_changed");
    assert_eq!(access_evt["role"], "viewer");
    let _ = next_non_heartbeat(&mut member_ws, Duration::from_millis(200)).await;
    let _ = next_non_heartbeat(&mut owner_ws, Duration::from_millis(200)).await;

    emit_discovery().await;
    assert_eq!(
        next_non_heartbeat(&mut owner_ws, PATIENCE).await.unwrap()["type"],
        "source_discovery"
    );
    assert!(
        next_non_heartbeat(&mut member_ws, Duration::from_millis(300))
            .await
            .is_none(),
        "downgraded viewer must stop receiving BrowseSources WS events"
    );

    // 2. Remove member: open socket receives project_access_changed { role: null } and gets no further events.
    let remove_res = api
        .request(
            Method::DELETE,
            &format!("/api/v1/projects/{project_id}/members/{member_id}"),
            Some(&owner_session),
            None,
        )
        .await;
    assert_eq!(remove_res.status(), StatusCode::NO_CONTENT);

    let removed_evt = next_non_heartbeat(&mut member_ws, PATIENCE).await.unwrap();
    assert_eq!(removed_evt["type"], "project_access_changed");
    assert_eq!(removed_evt["role"], Value::Null);

    // Member immediately gets 404 on project routes.
    let after_remove = api
        .get(&format!("/api/v1/projects/{project_id}"), &member_session)
        .await;
    assert_eq!(error(after_remove).await, (404, "not_found".into()));

    server
        .state
        .live
        .publish_project(
            &db,
            project_id,
            ProjectPermission::ViewProject,
            &json!({ "type": "project_members_changed", "project_id": project_id }),
        )
        .await;
    assert!(
        next_non_heartbeat(&mut member_ws, Duration::from_millis(300))
            .await
            .is_none(),
        "removed member must stop receiving all project WS events"
    );

    server.state.shutdown.cancel();
    let _ = timeout(PATIENCE, server.stopped).await;
}

#[sqlx::test]
async fn owner_deletion_names_shared_projects_and_member_deletion_keeps_former_member_log(
    db: PgPool,
) {
    let api = Api::new(db.clone());
    let owner_email = new_address();
    let member_email = new_address();
    api.account(&owner_email, PASSWORD).await;
    api.account(&member_email, PASSWORD).await;

    let owner_session = api.login(&owner_email, PASSWORD).await;
    let member_session = api.login(&member_email, PASSWORD).await;

    let _ = api
        .request(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&member_session),
            Some(json!({ "display_name": "Temporary Member" })),
        )
        .await;

    let solo_project = create_project(&api, &owner_session, "Solo Project").await;
    let shared_project = create_project(&api, &owner_session, "Team Project").await;

    let (_, token) = invite_and_token(
        &api,
        &owner_session,
        shared_project,
        &member_email,
        "editor",
        None,
    )
    .await;
    assert_eq!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&member_session),
            Some(json!({ "token": token })),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Owner's deletion preview names Team Project, not Solo Project.
    let preview = support::json(api.get("/api/v1/auth/account", &owner_session).await).await;
    let shared = preview["shared_projects"].as_array().unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0]["id"], shared_project.to_string());
    assert_eq!(shared[0]["name"], "Team Project");
    assert_eq!(shared[0]["member_count"], 2);
    assert_ne!(shared[0]["id"], solo_project.to_string());

    // Member leaves then deletes their own account -> audit history stays under "Former member" with no email PII.
    let leave_res = api
        .request(
            Method::POST,
            &format!("/api/v1/projects/{shared_project}/leave"),
            Some(&member_session),
            None,
        )
        .await;
    assert_eq!(leave_res.status(), StatusCode::NO_CONTENT);

    let del_member = api
        .request(
            Method::DELETE,
            "/api/v1/auth/account",
            Some(&member_session),
            Some(json!({ "confirm_email": member_email, "password": PASSWORD })),
        )
        .await;
    assert_eq!(del_member.status(), StatusCode::NO_CONTENT);

    let log = support::json(
        api.get(
            &format!("/api/v1/projects/{shared_project}/members/log"),
            &owner_session,
        )
        .await,
    )
    .await;
    let entries = log.as_array().unwrap();
    assert!(entries.iter().any(|e| {
        e["action"] == "left"
            && e["actor_former"] == true
            && e["target_former"] == true
            && e["target_email"] == Value::Null
    }));
    assert!(entries.iter().any(|e| {
        e["action"] == "joined"
            && e["actor_former"] == true
            && e["target_former"] == true
            && e["target_email"] == Value::Null
    }));

    // Connect a remaining member on /ws/app before the owner deletes their account.
    let live_email = new_address();
    api.account(&live_email, PASSWORD).await;
    let live_session = api.login(&live_email, PASSWORD).await;
    let (_, live_token) = invite_and_token(
        &api,
        &owner_session,
        shared_project,
        &live_email,
        "viewer",
        None,
    )
    .await;
    assert_eq!(
        api.request(
            Method::POST,
            "/api/v1/invitations/accept",
            Some(&live_session),
            Some(json!({ "token": live_token })),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let server = support::start(api.state.clone()).await;
    let mut live_ws = connect_ws(&server, &live_session).await;

    // Owner deletes their account -> shared project cascades, and remaining members receive
    // project_access_changed { role: null } on /ws/app within 5 seconds and lose access.
    let del_owner = api
        .request(
            Method::DELETE,
            "/api/v1/auth/account",
            Some(&owner_session),
            Some(json!({ "confirm_email": owner_email, "password": PASSWORD })),
        )
        .await;
    assert_eq!(del_owner.status(), StatusCode::NO_CONTENT);

    let cascade_evt = next_non_heartbeat(&mut live_ws, PATIENCE).await.unwrap();
    assert_eq!(cascade_evt["type"], "project_access_changed");
    assert_eq!(cascade_evt["project_id"], shared_project.to_string());
    assert_eq!(cascade_evt["role"], Value::Null);

    let after_owner_del = api
        .get(&format!("/api/v1/projects/{shared_project}"), &live_session)
        .await;
    assert_eq!(error(after_owner_del).await, (404, "not_found".into()));

    server
        .state
        .live
        .publish_project(
            &db,
            shared_project,
            ProjectPermission::ViewProject,
            &json!({ "type": "project_members_changed", "project_id": shared_project }),
        )
        .await;
    assert!(
        next_non_heartbeat(&mut live_ws, Duration::from_millis(300))
            .await
            .is_none(),
        "member of cascade-deleted project must stop receiving project WS events"
    );

    server.state.shutdown.cancel();
    let _ = timeout(PATIENCE, server.stopped).await;

    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM projects WHERE id = $1")
        .bind(shared_project)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}

#[sqlx::test]
async fn invite_rate_limits_apply_per_address_and_per_owner(db: PgPool) {
    let api = Api::new(db);
    let owner_email = new_address();
    api.account(&owner_email, PASSWORD).await;
    let owner_session = api.login(&owner_email, PASSWORD).await;
    let project_id = create_project(&api, &owner_session, "Rate Limit Project").await;

    // 1. Per-address limit: 1 invite + 2 resends -> 4th email to same address returns 429.
    let target = new_address();
    let (inv, _) =
        invite_and_token(&api, &owner_session, project_id, &target, "viewer", None).await;
    let inv_id = inv["id"].as_str().unwrap();

    for _ in 0..2 {
        let res = api
            .request(
                Method::POST,
                &format!("/api/v1/projects/{project_id}/invitations/{inv_id}/resend"),
                Some(&owner_session),
                None,
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let blocked_addr = api
        .request(
            Method::POST,
            &format!("/api/v1/projects/{project_id}/invitations/{inv_id}/resend"),
            Some(&owner_session),
            None,
        )
        .await;
    assert_eq!(error(blocked_addr).await, (429, "rate_limited".into()));

    // 2. Per-owner limit: 20 invites to distinct addresses succeed, 21st returns 429.
    let burst_owner_email = new_address();
    api.account(&burst_owner_email, PASSWORD).await;
    let burst_owner_session = api.login(&burst_owner_email, PASSWORD).await;
    let burst_project = create_project(&api, &burst_owner_session, "Owner Burst Project").await;

    for _ in 0..20 {
        let recipient = new_address();
        let res = api
            .request(
                Method::POST,
                &format!("/api/v1/projects/{burst_project}/invitations"),
                Some(&burst_owner_session),
                Some(json!({ "email": recipient, "role": "viewer" })),
            )
            .await;
        assert_eq!(res.status(), StatusCode::CREATED);
    }
    let blocked_owner = api
        .request(
            Method::POST,
            &format!("/api/v1/projects/{burst_project}/invitations"),
            Some(&burst_owner_session),
            Some(json!({ "email": new_address(), "role": "viewer" })),
        )
        .await;
    assert_eq!(error(blocked_owner).await, (429, "rate_limited".into()));
}
