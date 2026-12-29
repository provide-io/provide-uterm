// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The pages behind a tunnel's links, from the tunnel's creation to the page
//! its viewer sees: the tunnel routes, the authentication and the pages
//! together.

#![cfg(test)]

mod server_support;

use provide_uterm::serverconfig::CookieSameSite;
use serde_json::{json, Value};
use server_support::{config, token, Reply, TestServer};

const BOOTSTRAP: &str = "<script type='application/json' id='app-bootstrap'>";

fn bootstrap(page: &Reply) -> Value {
    assert_eq!(page.status, 200, "{}", page.body);
    let (_, data) = page.body.split_once(BOOTSTRAP).unwrap();
    let (data, _) = data.split_once("</script>").unwrap();
    serde_json::from_str(data).unwrap()
}

/// `name=value` and the attributes of the cookie `name` an answer sets.
fn cookie(reply: &Reply, name: &str) -> Option<(String, String)> {
    let mut headers = reply.headers.iter();
    let set = headers.find(|(key, value)| {
        key == "set-cookie" && value.strip_prefix(name).is_some_and(|v| v.starts_with('='))
    });
    let (pair, attributes) = set?.1.split_once("; ")?;
    Some((pair.to_owned(), attributes.to_owned()))
}

/// Follows a link as a browser does, returning the cookie it got and the page
/// it was sent to.
async fn follow(server: &TestServer, link: &Value) -> (String, String) {
    // The link names the address the operator configured, not the test's port.
    let (_, path) = link.as_str().unwrap().split_once("/s/").unwrap();
    let reply = server.get(&format!("/s/{path}"), "").await;
    assert_eq!(reply.status, 302, "{}", reply.body);
    let set = reply.header("set-cookie").unwrap();
    let (pair, _) = set.split_once("; ").unwrap();
    let page = reply.header("location").unwrap().to_owned();
    (pair.to_owned(), page)
}

async fn visit(server: &TestServer, page: &str, cookie: &str) -> Reply {
    let headers = [("Cookie", cookie), ("X-Forwarded-Proto", "https")];
    server.raw("GET", page, &headers, "").await
}

async fn start(cookie_secure: bool) -> (TestServer, Value) {
    let mut config = config();
    config.tunnel.cookie_samesite = CookieSameSite::Strict;
    config.tunnel.cookie_secure = cookie_secure;
    let server = TestServer::start(config).await;
    let body = json!({"display_name": "Shared Box"});
    let made = server
        .send("POST", "/api/tunnels", &server.tokens.operator, Some(&body))
        .await;
    assert_eq!(made.status, 200, "{}", made.body);
    (server, made.json())
}

/// Reference `routes/pages.py`: `_share_role` and the share token cookie come
/// from the link, whichever of the two it is.
#[tokio::test]
async fn both_links_open_their_page_and_keep_their_cookie() {
    for (cookie_secure, secure) in [(true, "; Secure"), (false, "")] {
        let (server, made) = start(cookie_secure).await;
        let id = made["tunnel_id"].as_str().unwrap();
        for (link, page, role) in [
            ("share_url", "session", "viewer"),
            ("control_url", "operator", "operator"),
        ] {
            let (cookies, location) = follow(&server, &made[link]).await;
            assert_eq!(location, format!("/app/{page}/{id}"));
            let reply = visit(&server, &location, &cookies).await;
            let data = bootstrap(&reply);
            assert_eq!(data["share_role"], role, "{link}");
            assert_eq!(data["session_id"], id);
            let kept = cookie(&reply, &format!("uterm_tunnel_{id}"));
            let attributes = format!("HttpOnly; Path=/; SameSite=strict{secure}");
            assert_eq!(kept, Some((cookies.clone(), attributes)), "{link}");
            let (_, secret) = cookies.split_once('=').unwrap();
            assert!(!reply.body.contains(secret), "a script could read it");
        }
        server.stop().await;
    }
}

/// A link opens its own session and nothing else, and only while it is good.
#[tokio::test]
async fn a_link_opens_one_session_until_it_is_revoked() {
    let (server, made) = start(true).await;
    let id = made["tunnel_id"].as_str().unwrap();
    server.add_session("other", None, "public");
    for link in ["share_url", "control_url"] {
        let (cookies, location) = follow(&server, &made[link]).await;
        assert_eq!(visit(&server, &location, &cookies).await.status, 200);
        let forged = cookies.replace(id, "other");
        for page in ["/app/session/other", "/app/", "/api/sessions/other"] {
            assert_eq!(visit(&server, page, &cookies).await.status, 401, "{page}");
            assert_eq!(visit(&server, page, &forged).await.status, 401, "{page}");
        }
    }
    let (server_side, page) = (
        format!("/api/tunnels/{id}/tokens"),
        format!("/app/session/{id}"),
    );
    let made = server
        .send(
            "POST",
            &format!("{server_side}/rotate"),
            &server.tokens.operator,
            None,
        )
        .await
        .json();
    let (cookies, _) = follow(&server, &made["share_url"]).await;
    assert_eq!(visit(&server, &page, &cookies).await.status, 200);
    let gone = server
        .send("DELETE", &server_side, &server.tokens.operator, None)
        .await;
    assert_eq!(gone.status, 200);
    assert_eq!(visit(&server, &page, &cookies).await.status, 401);
    server.stop().await;
}

/// Whoever signs tokens may name a subject like a link's. That makes nobody a
/// link's holder, whatever cookie comes with it.
#[tokio::test]
async fn a_subject_named_like_a_link_is_not_one() {
    let (server, _) = start(true).await;
    server.add_session("s1", None, "public");
    let subject = token("share:s1:operator", "admin", json!({}));
    let bearer = format!("Bearer {subject}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Cookie", "uterm_tunnel_s1=anything"),
    ];
    let reply = server.raw("GET", "/app/session/s1", &headers, "").await;
    assert_eq!(bootstrap(&reply)["share_role"], Value::Null);
    assert_eq!(cookie(&reply, "uterm_tunnel_s1"), None);
    server.stop().await;
}
