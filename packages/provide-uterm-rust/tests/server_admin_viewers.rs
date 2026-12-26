// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Taking share links back (Go `routes_viewers_test.go`,
//! `routes_viewers_subject_test.go`).

#![cfg(test)]

mod server_support;

use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use futures_util::StreamExt as _;
use provide_uterm::server::{AppState, AuthPrincipal, RouteGroup, WorkerId, WsUpgrade};
use provide_uterm::serverauth::{Principal, Role};
use serde_json::{json, Value};
use server_support::{config, token, within, Reply, TestServer};
use tokio_tungstenite::tungstenite::Message;

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

fn probes(state: &AppState) -> RouteGroup {
    RouteGroup::new(state).websocket("/t/watch/{worker_id}", get(watch))
}

/// Registers a browser with the hub and says as what.
async fn watch(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    WorkerId(id): WorkerId,
    upgrade: WsUpgrade,
) -> Response {
    upgrade.accept(move |sender, mut reader| async move {
        let browser = state.admit_browser(&id, sender.clone(), &principal);
        let hub = &state.hub;
        let role = hub.resolve_role_for_browser(browser.conn(), &id).await;
        let Ok(role) = role else { return };
        let registered = hub.register_browser(&id, browser.conn(), role, false).await;
        assert!(registered.is_ok());
        let _ = sender.send_text(role.as_str()).await;
        while reader.next().await.is_some() {}
        let _ = hub
            .cleanup_browser_disconnect(&id, browser.conn(), false)
            .await;
    })
}

async fn start() -> TestServer {
    let server = TestServer::start_with(config(), |builder| builder.routes(probes)).await;
    server.add_session("demo", Some("oper1"), "public");
    server.add_session("other", Some("oper1"), "public");
    server
}

fn share(session: &str, who: &str) -> String {
    token(&format!("share:{session}:{who}"), "viewer", json!({}))
}

async fn join(server: &TestServer, session: &str, token: &str) -> Socket {
    let path = format!("/t/watch/{session}");
    let mut socket = server.websocket(&path, token).await.unwrap();
    let hello = within(socket.next()).await.unwrap().unwrap();
    assert!(matches!(hello, Message::Text(_)), "{hello:?}");
    socket
}

async fn closed(socket: &mut Socket) -> (u16, String) {
    loop {
        if let Message::Close(frame) = within(socket.next()).await.unwrap().unwrap() {
            let frame = frame.unwrap();
            return (frame.code.into(), frame.reason.to_string());
        }
    }
}

async fn revoke(server: &TestServer, session: &str, token: &str, body: &str) -> Reply {
    let path = format!("/api/sessions/{session}/viewers/revoke");
    let bearer = format!("Bearer {token}");
    // No content type: the reference reads the body whatever it is called.
    let headers = [("Authorization", bearer.as_str())];
    server.raw("POST", &path, &headers, body).await
}

fn detail(reply: &Reply) -> (u16, Value) {
    (reply.status, reply.json()["detail"].clone())
}

/// Go `TestRevokeViewersClosesShareWatchersAndRefusesTheirTokens` and
/// `TestRevokeLeavesTheOwnerAndTheHijackHolderConnected`.
#[tokio::test]
async fn revoking_everyone_closes_share_viewers_and_nobody_else() {
    let server = start().await;
    let (link, second) = (share("demo", "a"), share("demo", "b"));
    let mut watcher = join(&server, "demo", &link).await;
    let mut another = join(&server, "demo", &second).await;
    let mut owner = join(&server, "demo", &server.tokens.operator).await;
    let mut elsewhere = join(&server, "other", &share("other", "a")).await;

    let reply = revoke(&server, "demo", &server.tokens.operator, "").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let answer = reply.json();
    let fields: Vec<&String> = answer.as_object().unwrap().keys().collect();
    assert_eq!(
        fields,
        [
            "session_id",
            "revoked_at",
            "closed",
            "close_code",
            "close_reason"
        ]
    );
    assert_eq!(answer["session_id"], "demo");
    assert_eq!(answer["closed"], 2);
    assert_eq!(answer["close_code"], 4410);
    assert_eq!(answer["close_reason"], "viewer access revoked");
    assert!(answer["revoked_at"].is_f64());
    let gone = (4410, "viewer access revoked".to_owned());
    assert_eq!(closed(&mut watcher).await, gone);
    assert_eq!(closed(&mut another).await, gone);

    let recording = "/api/sessions/demo/recording";
    assert_eq!(server.get(recording, &link).await.status, 403);
    let read = server.get(recording, &server.tokens.viewer).await;
    assert_eq!(read.status, 200, "an ordinary viewer still sees it");
    owner.close(None).await.unwrap();
    elsewhere.close(None).await.unwrap();
    server.stop().await;
}

/// Go `TestRevokingOneSubjectClosesOnlyItsSocketAndLetsAFreshTokenRejoin`.
#[tokio::test]
async fn revoking_one_subject_leaves_the_others() {
    let server = start().await;
    let link = share("demo", "a");
    let mut a = join(&server, "demo", &link).await;
    let mut b = join(&server, "demo", &share("demo", "b")).await;
    let body = json!({"subject": "share:demo:a"}).to_string();
    let body = format!(" \t\r\n{body}\n");
    let reply = revoke(&server, "demo", &server.tokens.admin, &body).await;
    let answer = reply.json();
    assert_eq!(answer["closed"], 1, "{answer}");
    assert_eq!(answer["subject"], "share:demo:a");
    assert_eq!(closed(&mut a).await.0, 4410);
    b.close(None).await.unwrap();

    let recording = "/api/sessions/demo/recording";
    assert_eq!(server.get(recording, &link).await.status, 403);
    // A link made for the same subject afterwards works.
    let mut principal = Principal::new("share:demo:a", [Role::Viewer]);
    let after = answer["revoked_at"].as_f64().unwrap() + 1.0;
    principal.claims.insert("iat".to_owned(), json!(after));
    let authz = &server.server.state().authz;
    assert!(!authz.share_viewer_revoked(&principal, "demo"));
    server.stop().await;
}

/// Go `TestAMalformedRevokeBodyIsA422ThatRevokesNothing`,
/// `TestASubjectThatIsNotThisSessionsShareSubjectIsA422`,
/// `TestARevokeBodyPastTheCapIsA422AndOneAtItIsRead`.
#[tokio::test]
async fn a_body_that_is_not_understood_revokes_nothing() {
    let server = start().await;
    let admin = server.tokens.admin.clone();
    let invalid = (422, json!("invalid request body"));
    let long = " ".repeat(4097);
    for body in [
        "{",
        "[]",
        "\"share:demo:a\"",
        "{\"subject\":null}",
        "{\"subject\":7}",
        "{\"Subject\":\"share:demo:a\"}",
        "{\"subject\":\"share:demo:\\udc00\"}",
        "\u{2003}",
        &long,
    ] {
        let reply = revoke(&server, "demo", &admin, body).await;
        assert_eq!(detail(&reply), invalid, "{body:?}");
    }
    let foreign = (
        422,
        json!("subject must be a share subject of this session"),
    );
    let long = format!("share:demo:{}", "x".repeat(502));
    assert_eq!(long.len(), 513);
    for subject in [
        "share:other:a",
        "share:demo:",
        "share:demo",
        "alice",
        "",
        &long,
    ] {
        let body = json!({"subject": subject}).to_string();
        let reply = revoke(&server, "demo", &admin, &body).await;
        assert_eq!(detail(&reply), foreign, "{subject:?}");
    }
    let authz = &server.server.state().authz;
    assert!(authz.share_viewer_revoked_sessions().is_empty());
    for body in ["null", "{}", &" ".repeat(4096)] {
        let reply = revoke(&server, "demo", &admin, body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert!(reply.json().get("subject").is_none());
    }
    // Who may not do it is told only that.
    let reply = revoke(&server, "demo", &server.tokens.viewer, "{").await;
    assert_eq!(detail(&reply), (403, json!("insufficient privileges")));
    let reply = revoke(&server, "nope", &admin, "{").await;
    assert_eq!(detail(&reply), (404, json!("unknown session: nope")));
    let reply = revoke(&server, "a%20b", &admin, "").await;
    let malformed = json!([{
        "type": "string_pattern_mismatch", "loc": ["path", "session_id"],
        "msg": "String should match pattern '^[\\w\\-]+$'", "input": "a b",
        "ctx": {"pattern": "^[\\w\\-]+$"},
    }]);
    assert_eq!(detail(&reply), (422, malformed));
    server.stop().await;
}

/// Go `TestASessionFullOfRevokedSubjectsAnswers429` and
/// `TestAWholeSessionRevokeFreesTheSessionsSubjectSlots`.
#[tokio::test]
async fn a_session_full_of_revoked_subjects() {
    let server = start().await;
    let admin = server.tokens.admin.clone();
    let authz = &server.server.state().authz;
    for n in 0..100 {
        let subject = format!("share:demo:{n}");
        authz
            .revoke_share_viewer_subject("demo", &subject, 1e12)
            .unwrap();
    }
    let body = json!({"subject": "share:demo:last"}).to_string();
    let reply = revoke(&server, "demo", &admin, &body).await;
    assert_eq!(
        detail(&reply),
        (
            429,
            json!("too many viewers of this session revoked one by one; revoke them all instead")
        )
    );
    server.stop().await;
}

/// Go `TestDeletingASessionForgetsItsCutoff`.
#[tokio::test]
async fn cutoffs_of_ended_sessions_are_forgotten() {
    let server = start().await;
    let authz = &server.server.state().authz;
    authz.revoke_share_viewers("ended", 1e12, None).unwrap();
    let admin = server.tokens.admin.clone();
    assert_eq!(revoke(&server, "demo", &admin, "").await.status, 200);
    assert_eq!(authz.share_viewer_revoked_sessions(), ["demo"]);
    server.stop().await;
}
