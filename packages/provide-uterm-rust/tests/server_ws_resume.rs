// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Resuming a browser's session after a reconnect.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use provide_uterm::hub::{
    new_real_clock, InMemoryResumeStore, ResumeSession, ResumeStoreError, ResumeTokenStore, Role,
};
use serde_json::{json, Value};
use server_support::{session, token, TestServer};
use server_ws_kit::{browser, events, eventually, hub, worker, Object, Peer, Setup};

/// The answer to a resume, if there was one.
async fn resume(peer: &mut Peer, token: &Value) -> Option<Object> {
    peer.send(json!({"type": "resume", "token": token})).await;
    let heard = peer.heard().await;
    heard
        .into_iter()
        .find(|frame| frame["type"] == "hello" && frame.get("resumed") == Some(&json!(true)))
}

async fn take_over(admin: &mut Peer) {
    admin.send(json!({"type": "hijack_request"})).await;
    loop {
        if admin.until("hijack_state").await["owner"] == "me" {
            return;
        }
    }
}

/// An owner that left, and its token.
async fn departed(server: &TestServer) -> Value {
    let (mut owner, hello) = browser(server, "s", &server.tokens.admin).await;
    take_over(&mut owner).await;
    owner.close().await;
    let hub = hub(server);
    eventually("the release", || !hub.check_still_hijacked("s")).await;
    hello["resume_token"].clone()
}

/// A token works once and is replaced.
#[tokio::test]
async fn tokens_are_single_use() {
    let server = Setup::new().start().await;
    let (first, hello) = browser(&server, "s", &server.tokens.viewer).await;
    let old = hello["resume_token"].clone();
    first.close().await;
    let (mut second, hello) = browser(&server, "s", &server.tokens.viewer).await;
    let own = hello["resume_token"].clone();
    let resumed = resume(&mut second, &old).await.unwrap();
    let new = resumed["resume_token"].clone();
    assert_ne!(new, old);
    assert_ne!(new, own);
    let expected = json!({
        "type": "hello",
        "worker_id": "s",
        "can_hijack": false,
        "hijacked": false,
        "hijacked_by_me": false,
        "worker_online": false,
        "input_mode": "hijack",
        "role": "viewer",
        "hijack_control": "ws",
        "hijack_step_supported": true,
        "capabilities": {"hijack_control": "ws", "hijack_step_supported": true},
        "resume_supported": true,
        "resume_token": new,
        "resumed": true,
        "mcp_supported": true,
        "vnc_supported": true,
    });
    assert_eq!(Value::Object(resumed).to_string(), expected.to_string());
    // Neither the used one nor the one the resume made useless.
    for spent in [&old, &own] {
        assert_eq!(resume(&mut second, spent).await, None);
    }
    second.close().await;
    let (mut third, _) = browser(&server, "s", &server.tokens.viewer).await;
    assert!(resume(&mut third, &new).await.is_some());
    server.stop().await;
}

/// Of many with the same token one wins.
#[tokio::test]
async fn a_token_cannot_be_shared() {
    let server = Setup::new().start().await;
    let (first, hello) = browser(&server, "s", &server.tokens.viewer).await;
    let token = &hello["resume_token"];
    first.close().await;
    let mut peers = Vec::new();
    for _ in 0..6 {
        peers.push(browser(&server, "s", &server.tokens.viewer).await.0);
    }
    let tries = peers.iter_mut().map(|peer| resume(peer, token));
    let answers = futures_util::future::join_all(tries).await;
    assert_eq!(answers.iter().flatten().count(), 1);
    server.stop().await;
}

#[tokio::test]
async fn an_owner_gets_its_session_back() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let token = departed(&server).await;
    worker.action("pause").await;
    worker.action("resume").await;
    let (mut back, hello) = browser(&server, "s", &server.tokens.admin).await;
    assert_eq!(hello["hijacked"], false);
    let resumed = resume(&mut back, &token).await.unwrap();
    assert_eq!(resumed["hijacked_by_me"], true);
    let pause = worker.action("pause").await;
    assert_eq!(
        (&pause["owner"], &pause["lease_s"]),
        (&json!("dashboard"), &json!(0))
    );
    back.raw("mine\r").await;
    assert_eq!(worker.until("term").await["data"], "mine\r");
    let acquired = (
        "hijack_acquired".to_owned(),
        json!({"owner": "dashboard_resume"}),
    );
    assert!(events(&server, "s").contains(&acquired));
    back.close().await;
    worker.action("resume").await;
    server.stop().await;
}

/// Whoever holds the session now keeps it, and the token stays good.
#[tokio::test]
async fn a_successor_is_not_robbed() {
    let server = Setup::new().start().await;
    let _worker = worker(&server, "s").await;
    let token = departed(&server).await;
    let (mut successor, _) = browser(&server, "s", &server.tokens.admin).await;
    take_over(&mut successor).await;
    let (mut stale, _) = browser(&server, "s", &server.tokens.admin).await;
    assert_eq!(resume(&mut stale, &token).await, None);
    assert!(successor
        .heard()
        .await
        .iter()
        .all(|f| f.get("owner") != Some(&json!("other"))));
    successor.send(json!({"type": "hijack_release"})).await;
    successor.heard().await;
    let resumed = resume(&mut stale, &token).await.unwrap();
    assert_eq!(resumed["hijacked_by_me"], true);
    server.stop().await;
}

/// With the setting for it, the role comes back without the lease.
#[tokio::test]
async fn a_stale_owner_may_be_let_back_in_as_a_reader() {
    let server = Setup::new()
        .config(|config| config.allow_stale_owner_role_resume = true)
        .start()
        .await;
    let _worker = worker(&server, "s").await;
    let token = departed(&server).await;
    let (mut successor, _) = browser(&server, "s", &server.tokens.admin).await;
    take_over(&mut successor).await;
    let (mut stale, _) = browser(&server, "s", &server.tokens.admin).await;
    let resumed = resume(&mut stale, &token).await.unwrap();
    assert_eq!(
        (&resumed["hijacked"], &resumed["hijacked_by_me"]),
        (&json!(true), &json!(false))
    );
    server.stop().await;
}

/// An owner that uses its own current token gets a new one and stays owner.
#[tokio::test]
async fn an_owner_that_resumes_itself_stays_owner() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let (mut owner, hello) = browser(&server, "s", &server.tokens.admin).await;
    take_over(&mut owner).await;
    let resumed = resume(&mut owner, &hello["resume_token"]).await.unwrap();
    assert_eq!(resumed["hijacked_by_me"], true);
    owner.raw("still\r").await;
    assert_eq!(worker.until("term").await["data"], "still\r");
    let store = hub(&server).resume_store().cloned().unwrap();
    for (hello, lives) in [(hello, false), (resumed, true)] {
        let token = hello["resume_token"].as_str().unwrap();
        assert_eq!(store.get(token).await.unwrap().is_some(), lives);
    }
    server.stop().await;
}

/// A token never gives more than the caller has now, nor more than it had.
#[tokio::test]
async fn roles_do_not_grow() {
    let server = Setup::new().start().await;
    let _worker = worker(&server, "s").await;
    let admins = departed(&server).await;
    // The same person, who is an admin no more.
    let less = token("admin1", "viewer", json!({}));
    let (mut viewer, _) = browser(&server, "s", &less).await;
    let resumed = resume(&mut viewer, &admins).await.unwrap();
    assert_eq!(
        (&resumed["role"], &resumed["hijacked_by_me"]),
        (&json!("viewer"), &json!(false))
    );
    viewer.send(json!({"type": "hijack_request"})).await;
    assert_eq!(viewer.error().await, "Hijack requires admin role.");

    let (past, hello) = browser(&server, "s", &less).await;
    let viewers = hello["resume_token"].clone();
    past.close().await;
    let (mut admin, _) = browser(&server, "s", &server.tokens.admin).await;
    let resumed = resume(&mut admin, &viewers).await.unwrap();
    assert_eq!(resumed["role"], "viewer");
    admin.send(json!({"type": "hijack_request"})).await;
    assert_eq!(admin.error().await, "Hijack requires admin role.");
    server.stop().await;
}

/// The token of one session opens no other, also not a later one of the same
/// name.
#[tokio::test]
async fn sessions_that_are_gone() {
    let server = Setup::new().start().await;
    server.add_session("t", Some("alice"), "public");
    let (first, hello) = browser(&server, "s", &server.tokens.admin).await;
    let token = hello["resume_token"].clone();
    first.close().await;
    let (mut elsewhere, _) = browser(&server, "t", &server.tokens.admin).await;
    assert_eq!(resume(&mut elsewhere, &token).await, None);

    // An admin gets in without a session, but not with a token of one.
    provide_uterm::server::SessionRegistry::delete(server.registry.as_ref(), "s")
        .await
        .unwrap();
    let (mut back, _) = browser(&server, "s", &server.tokens.admin).await;
    assert_eq!(resume(&mut back, &token).await, None);

    let mut successor = session("s", Some("alice"), "public");
    successor.created_at = "2100-01-01T00:00:00Z".parse().unwrap();
    server.registry.insert(successor);
    // Whoever is there when a session is made is not in it.
    let (mut back, _) = browser(&server, "s", &server.tokens.admin).await;
    assert_eq!(resume(&mut back, &token).await, None);
    let mut original = session("s", Some("alice"), "public");
    original.created_at = "2020-01-01T00:00:00Z".parse().unwrap();
    server.registry.insert(original);
    let (mut back, _) = browser(&server, "s", &server.tokens.admin).await;
    assert!(resume(&mut back, &token).await.is_some());
    server.stop().await;
}

#[tokio::test]
async fn what_is_no_token() {
    let server = Setup::new().start().await;
    let (mut peer, _) = browser(&server, "s", &server.tokens.admin).await;
    for token in [
        json!(null),
        json!(""),
        json!(5),
        json!(["x"]),
        json!("never minted"),
    ] {
        assert_eq!(resume(&mut peer, &token).await, None, "{token}");
    }
    server.stop().await;
}

#[tokio::test]
async fn tokens_expire() {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup.hub(|hub| hub.resume_ttl_s = 30.0).start().await;
    let (first, hello) = browser(&server, "s", &server.tokens.admin).await;
    first.close().await;
    clock.set_monotonic(31.0);
    let (mut back, _) = browser(&server, "s", &server.tokens.admin).await;
    assert_eq!(resume(&mut back, &hello["resume_token"]).await, None);
    server.stop().await;
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// A store that fails on demand and remembers what it minted.
struct Shaky {
    inner: InMemoryResumeStore,
    create_fails: AtomicBool,
    consume_fails: AtomicBool,
    consume_finds_nothing: AtomicBool,
    minted: Mutex<Vec<String>>,
}

impl Shaky {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: InMemoryResumeStore::new(new_real_clock()),
            create_fails: AtomicBool::default(),
            consume_fails: AtomicBool::default(),
            consume_finds_nothing: AtomicBool::default(),
            minted: Mutex::default(),
        })
    }

    fn check(flag: &AtomicBool) -> Result<(), ResumeStoreError> {
        if flag.load(Ordering::SeqCst) {
            return Err(ResumeStoreError("store offline".into()));
        }
        Ok(())
    }
}

#[async_trait]
impl ResumeTokenStore for Shaky {
    async fn create(
        &self,
        id: &str,
        role: Role,
        ttl_s: f64,
        holder: Option<&str>,
    ) -> Result<String, ResumeStoreError> {
        Self::check(&self.create_fails)?;
        let token = self.inner.create(id, role, ttl_s, holder).await?;
        lock(&self.minted).push(token.clone());
        Ok(token)
    }

    async fn get(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        self.inner.get(token).await
    }

    async fn consume(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        Self::check(&self.consume_fails)?;
        if self.consume_finds_nothing.load(Ordering::SeqCst) {
            return Ok(None);
        }
        self.inner.consume(token).await
    }

    async fn mark_hijack_owner(&self, token: &str, is_owner: bool) -> Result<(), ResumeStoreError> {
        self.inner.mark_hijack_owner(token, is_owner).await
    }

    async fn revoke(&self, token: &str) -> Result<(), ResumeStoreError> {
        self.inner.revoke(token).await
    }
}

/// A resume that fails half-way is undone: the lease is given back, the new
/// token is worthless, the old one still works and so does the connection.
#[tokio::test]
async fn failures_are_undone() {
    let store = Shaky::new();
    let shared = Arc::clone(&store);
    let server = Setup::new()
        .hub(|hub| hub.resume_store = Some(shared))
        .start()
        .await;
    let mut worker = worker(&server, "s").await;
    let token = departed(&server).await;
    worker.action("resume").await;
    let (mut back, _) = browser(&server, "s", &server.tokens.admin).await;
    for flag in [
        &store.create_fails,
        &store.consume_fails,
        &store.consume_finds_nothing,
    ] {
        let minted = lock(&store.minted).len();
        flag.store(true, Ordering::SeqCst);
        assert_eq!(resume(&mut back, &token).await, None);
        flag.store(false, Ordering::SeqCst);
        worker.action("pause").await;
        worker.action("resume").await;
        assert!(!hub(&server).check_still_hijacked("s"));
        let leaked = lock(&store.minted)[minted..].to_vec();
        for token in leaked {
            assert!(store.inner.get(&token).await.unwrap().is_none());
        }
    }
    let resumed = resume(&mut back, &token).await.unwrap();
    assert_eq!(resumed["hijacked_by_me"], true);
    server.stop().await;
}

/// Whoever may not see the session does not get in with a token either.
#[tokio::test]
async fn a_token_is_no_admission() {
    let server = Setup::new().start().await;
    server.add_session("p", Some("alice"), "private");
    let alice = token("alice", "viewer", json!({}));
    let (_owner, _) = browser(&server, "p", &alice).await;
    let path = "/ws/browser/p/term";
    let stranger = server.websocket(path, &server.tokens.viewer).await;
    let refusal = (1008, "insufficient privileges".to_owned());
    assert_eq!(Peer::new(stranger.unwrap()).end().await, Some(refusal));
    server.stop().await;
}
