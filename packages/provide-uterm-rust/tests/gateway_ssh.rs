// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The SSH gateway between a real russh client and an in-test upstream: the Go
//! port's live tests, who gets in, and as whom.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod gateway_support;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use gateway_support::*;
use provide_uterm::auth::{AuthError, ResolvedIdentity, SshKeyResolver};
use provide_uterm::gateway::*;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse, Msg};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{key::safe_rng, Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::{Channel, ChannelMsg};
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

const RECONNECTING: &[u8] = b"\x1b7\x1b[999;1H\x1b[2;36m* reconnecting...\x1b[0m\x1b8";

struct Running {
    address: SocketAddr,
    fingerprint: String,
    /// Dropping it stops the gateway.
    stop: Option<oneshot::Sender<()>>,
}

async fn start(url: &str, change: impl FnOnce(&mut SshGatewayOptions)) -> Running {
    let mut options = SshGatewayOptions::default();
    options.upstream.reconnect_delay = Duration::ZERO;
    change(&mut options);
    let gateway = SshWsGateway::new(url, options).unwrap();
    let fingerprint = gateway.host_key_fingerprint();
    let listener = gateway.start("127.0.0.1", 0).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let shutdown = async {
            let _ = stopped.await;
        };
        gateway.serve(listener, shutdown).await.unwrap();
    });
    Running {
        address,
        fingerprint,
        stop: Some(stop),
    }
}

/// Checks the host key against the gateway's.
struct Client {
    fingerprint: String,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        Ok(key.fingerprint(HashAlg::Sha256).to_string() == self.fingerprint)
    }
}

impl Running {
    async fn connect(&self) -> Handle<Client> {
        let config = Arc::new(client::Config::default());
        let handler = Client {
            fingerprint: self.fingerprint.clone(),
        };
        soon(
            "ssh handshake",
            client::connect(config, self.address, handler),
        )
        .await
        .unwrap()
    }

    /// Logged in with a password, which anyone may.
    async fn login(&self) -> Handle<Client> {
        let mut client = self.connect().await;
        let auth = client.authenticate_password("anyone", "pw").await; // pragma: allowlist secret
        assert_eq!(auth.unwrap(), AuthResult::Success);
        client
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn fingerprint(key: &PrivateKey) -> String {
    key.public_key().fingerprint(HashAlg::Sha256).to_string()
}

async fn login_with(client: &mut Handle<Client>, key: &PrivateKey) -> bool {
    let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None);
    let auth = client.authenticate_publickey("alice", key).await;
    auth.unwrap() == AuthResult::Success
}

async fn shell(client: &Handle<Client>) -> Channel<Msg> {
    let channel = client.channel_open_session().await.unwrap();
    channel.request_shell(true).await.unwrap();
    channel
}

/// The channel's next message that is not flow control.
async fn next(channel: &mut Channel<Msg>) -> Option<ChannelMsg> {
    loop {
        match soon("channel message", channel.wait()).await {
            Some(ChannelMsg::WindowAdjusted { .. }) => {}
            message => return message,
        }
    }
}

async fn expect_reply(channel: &mut Channel<Msg>, granted: bool) {
    let reply = next(channel).await;
    let want = if granted {
        matches!(reply, Some(ChannelMsg::Success))
    } else {
        matches!(reply, Some(ChannelMsg::Failure))
    };
    assert!(want, "{reply:?}");
}

async fn expect_output(channel: &mut Channel<Msg>, want: &[u8]) {
    let mut got = Vec::new();
    while got != want {
        assert!(want.starts_with(&got), "{got:?}, not {want:?}");
        match next(channel).await {
            Some(ChannelMsg::Data { data }) => got.extend_from_slice(&data),
            other => panic!("{other:?} instead of output"),
        }
    }
}

/// Reads to the end of the channel; returns the exit status.
async fn ending(channel: &mut Channel<Msg>) -> Option<u32> {
    let mut status = None;
    while let Some(message) = next(channel).await {
        if let ChannelMsg::ExitStatus { exit_status } = message {
            status = Some(exit_status);
        }
    }
    status
}

/// Knows one key. Says it had another fingerprint, which must not matter.
struct Directory {
    fingerprint: String,
    subject: &'static str,
}

#[async_trait]
impl SshKeyResolver for Directory {
    async fn resolve(
        &self,
        fingerprint: &str,
        pubkey_blob: &[u8],
        username: &str,
    ) -> Result<Option<ResolvedIdentity>, AuthError> {
        if username == "broken" {
            return Err(AuthError::MissingPayload);
        }
        let key = russh::keys::PublicKey::from_bytes(pubkey_blob).unwrap();
        assert_eq!(key.fingerprint(HashAlg::Sha256).to_string(), fingerprint);
        Ok((fingerprint == self.fingerprint).then(|| ResolvedIdentity {
            subject: self.subject.to_owned(),
            claims: Map::from_iter([("role".to_owned(), json!("op"))]),
            fingerprint: "SHA256:forged".to_owned(),
        }))
    }
}

fn directory(key: &PrivateKey) -> Arc<dyn SshKeyResolver> {
    Arc::new(Directory {
        fingerprint: fingerprint(key),
        subject: "user:alice",
    })
}

#[tokio::test]
async fn pumps_both_ways() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    let mut channel = shell(&client).await;
    expect_reply(&mut channel, true).await;
    let mut peer = upstream.peer().await;
    assert_eq!(peer.target, "/ws");
    // Nobody in particular: no identity.
    peer.hello().await;
    let every: Vec<u8> = (0..=255).collect();
    channel.data(&every[..]).await.unwrap();
    peer.expect(&every).await;
    // SSH has its own line discipline.
    peer.send(&every).await;
    expect_output(&mut channel, &every).await;
    let large = vec![b'x'; 600_000];
    peer.send(&large).await;
    expect_output(&mut channel, &large).await;

    peer.close(CloseCode::Normal).await;
    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/sshtransport_golden.json"
    );
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(golden).unwrap()).unwrap();
    let exited = &golden["writes"]["after_close"]["exited"];
    assert_eq!(json!([ending(&mut channel).await]), *exited);
}

#[tokio::test]
async fn the_environment_sets_the_palette() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    let mut open = Vec::new();
    for (term, var, target) in [
        ("xterm", Some("truecolor"), "/ws?colormode=passthrough"),
        ("xterm-256color", None, "/ws?colormode=256"),
        ("strange", None, "/ws"),
    ] {
        let mut channel = client.channel_open_session().await.unwrap();
        channel
            .request_pty(true, term, 80, 24, 0, 0, &[])
            .await
            .unwrap();
        expect_reply(&mut channel, true).await;
        channel.set_env(true, "LANG", "C").await.unwrap();
        expect_reply(&mut channel, true).await;
        if let Some(var) = var {
            channel.set_env(true, "COLORTERM", var).await.unwrap();
            expect_reply(&mut channel, true).await;
        }
        channel.request_shell(true).await.unwrap();
        expect_reply(&mut channel, true).await;
        let peer = upstream.peer().await;
        assert_eq!(peer.target, target, "{term}");
        open.push((channel, peer));
    }
}

#[tokio::test]
async fn a_command_starts_the_session_and_nothing_else_does() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    let mut channel = client.channel_open_session().await.unwrap();
    channel.request_subsystem(true, "sftp").await.unwrap();
    expect_reply(&mut channel, false).await;
    channel
        .request_x11(true, false, "MIT", "00", 0)
        .await
        .unwrap();
    expect_reply(&mut channel, false).await;
    channel.agent_forward(true).await.unwrap();
    expect_reply(&mut channel, false).await;
    channel.exec(true, "run-me").await.unwrap();
    expect_reply(&mut channel, true).await;
    // One session per channel.
    channel.request_shell(true).await.unwrap();
    expect_reply(&mut channel, false).await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    channel.data(&b"xy"[..]).await.unwrap();
    peer.expect(b"xy").await;
}

#[tokio::test]
async fn only_sessions_are_opened() {
    let upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    let forward = client.channel_open_direct_tcpip("127.0.0.1", 80, "127.0.0.1", 1);
    assert!(forward.await.is_err());
    assert!(client.tcpip_forward("127.0.0.1", 0).await.is_err());
}

#[tokio::test]
async fn keyboard_interactive_logs_in() {
    let upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut client = gateway.connect().await;
    let auth = client
        .authenticate_keyboard_interactive_start("anyone", None)
        .await
        .unwrap();
    assert!(matches!(auth, KeyboardInteractiveAuthResponse::Success));
}

#[tokio::test]
async fn a_known_key_brings_its_identity() {
    let mut upstream = Upstream::start().await;
    let key = new_key();
    let gateway = start(&upstream.url, |o| {
        o.key_resolver = Some(directory(&key));
        o.upstream_proxy_secret = b"shared".to_vec(); // pragma: allowlist secret
    })
    .await;
    let mut client = gateway.connect().await;
    assert!(login_with(&mut client, &key).await);
    let mut channel = shell(&client).await;
    expect_reply(&mut channel, true).await;
    let options = provide_uterm::ctrlmsg::IdentityOptions {
        claims: Some(Map::from_iter([("role".to_owned(), json!("op"))])),
        fingerprint: fingerprint(&key),
        transport: "ssh".to_owned(),
        secret: b"shared".to_vec(), // pragma: allowlist secret
    };
    let mut want = provide_uterm::ctrlmsg::make_identity("user:alice", options).unwrap();
    assert!(want.contains_key("signature"));
    // A signature may cover the moment it was made.
    let volatile = ["signature", "timestamp", "nonce", "ts", "issued_at"];
    want.retain(|key, _| !volatile.contains(&key.as_str()));
    // First on every WebSocket, not just the first one.
    for reconnect in [true, false] {
        let mut peer = upstream.peer().await;
        let mut identity = peer.control().await;
        assert!(identity.contains_key("signature"));
        identity.retain(|key, _| !volatile.contains(&key.as_str()));
        assert_eq!(identity, want);
        peer.hello().await;
        if reconnect {
            peer.drop_connection();
            expect_output(&mut channel, RECONNECTING).await;
        }
    }
}

/// Offering somebody's public key proves nothing. Only a login with that key
/// may carry its identity or reach its saved token.
#[tokio::test]
async fn an_unproven_key_lends_no_identity() {
    let dir = tempfile::tempdir().unwrap();
    let mut upstream = Upstream::start().await;
    let key = new_key();
    let base = dir.path().to_owned();
    let token = TokenFile::for_fingerprint(&base, Some(&fingerprint(&key))).unwrap();
    token.save(&ResumeToken::new("alices", None).unwrap()).await;
    let gateway = start(&upstream.url, |o| {
        o.key_resolver = Some(directory(&key));
        o.token_file = Some(base);
    })
    .await;

    let mut client = gateway.connect().await;
    let public = key.public_key().clone();
    let mut forger = Forger { signs: true };
    let auth = client.authenticate_publickey_with("alice", public, None, &mut forger);
    assert!(matches!(auth.await, Ok(AuthResult::Failure { .. })));
    let auth = client.authenticate_password("alice", "pw").await; // pragma: allowlist secret
    assert_eq!(auth.unwrap(), AuthResult::Success);
    let _channel = shell(&client).await;
    // Neither identity nor resume precedes the hello.
    let mut unproven = upstream.peer().await;
    unproven.hello().await;

    let mut client = gateway.connect().await;
    assert!(login_with(&mut client, &key).await);
    let _channel = shell(&client).await;
    let mut peer = upstream.peer().await;
    assert_eq!(peer.control().await["subject"], "user:alice");
    assert_eq!(peer.control().await["token"], "alices");
}

/// Knows alice's key and bob's.
struct Known(HashMap<String, &'static str>);

#[async_trait]
impl SshKeyResolver for Known {
    async fn resolve(
        &self,
        fingerprint: &str,
        _: &[u8],
        _: &str,
    ) -> Result<Option<ResolvedIdentity>, AuthError> {
        let name = self.0.get(fingerprint).filter(|name| **name != "mallory");
        Ok(name.map(|name| ResolvedIdentity {
            subject: format!("user:{name}"),
            claims: Map::new(),
            fingerprint: fingerprint.to_owned(),
        }))
    }
}

/// The reference's sequences of login requests, over the wire.
#[tokio::test]
async fn a_session_is_whose_key_signed_it() {
    let corpus = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/security_identity_golden.json"
    );
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(corpus).unwrap()).unwrap();
    let rows = corpus["ssh_gateway"].as_array().unwrap();
    assert_eq!(rows.len(), 11);
    let keys = ["alice", "bob", "mallory"].map(|name| (name, new_key()));
    let key_of = |name: &str| &keys.iter().find(|(n, _)| *n == name).unwrap().1;
    // The token a session resumes with tells whose key was accepted.
    let dir = tempfile::tempdir().unwrap();
    for (name, key) in &keys {
        let file = TokenFile::for_fingerprint(dir.path(), Some(&fingerprint(key))).unwrap();
        file.save(&ResumeToken::new(name, None).unwrap()).await;
    }
    for row in rows {
        let mut upstream = Upstream::start().await;
        let known = keys.iter().map(|(name, key)| (fingerprint(key), *name));
        let known = Known(known.collect());
        let gateway = start(&upstream.url, |o| {
            o.token_file = Some(dir.path().to_owned());
            if row["resolver"] == true {
                o.key_resolver = Some(Arc::new(known));
            }
        })
        .await;
        let mut client = gateway.connect().await;
        for request in row["requests"].as_array().unwrap() {
            let request = request.as_str().unwrap();
            let (kind, name) = request.split_once(':').unwrap_or((request, ""));
            match kind {
                "probe" | "badsig" => {
                    let public = key_of(name).public_key().clone();
                    let mut forger = Forger {
                        signs: kind == "badsig",
                    };
                    let auth =
                        client.authenticate_publickey_with("user", public, None, &mut forger);
                    assert!(!matches!(auth.await, Ok(AuthResult::Success)));
                }
                "signed" => assert!(login_with(&mut client, key_of(name)).await),
                "password" => {
                    let auth = client.authenticate_password("user", "pw").await; // pragma: allowlist secret
                    assert_eq!(auth.unwrap(), AuthResult::Success);
                }
                _ => {
                    let auth = client.authenticate_keyboard_interactive_start("user", None);
                    let auth = auth.await.unwrap();
                    assert!(matches!(auth, KeyboardInteractiveAuthResponse::Success));
                }
            }
        }
        let _channel = shell(&client).await;
        let mut peer = upstream.peer().await;
        if let Some(subject) = row["identity"]["subject"].as_str() {
            let identity = peer.control().await;
            assert_eq!(identity["subject"], subject, "{}", row["name"]);
            let name = subject.trim_start_matches("user:");
            assert_eq!(identity["fingerprint"], fingerprint(key_of(name)));
        }
        if let Some(name) = row["accepted_key"].as_str() {
            assert_eq!(peer.control().await["token"], name, "{}", row["name"]);
        }
        // Nothing else was claimed: the hello comes next.
        peer.hello().await;
    }
}

/// Signs with zeros, or having offered a key does not sign at all.
struct Forger {
    signs: bool,
}

#[derive(Debug)]
struct Gone;

impl From<russh::SendError> for Gone {
    fn from(_: russh::SendError) -> Self {
        Self
    }
}

impl russh::Signer for Forger {
    type Error = Gone;

    async fn auth_sign(
        &mut self,
        _: &russh::keys::agent::AgentIdentity,
        _: Option<HashAlg>,
        mut request: Vec<u8>,
    ) -> Result<Vec<u8>, Self::Error> {
        if !self.signs {
            return Err(Gone);
        }
        let algorithm = b"ssh-ed25519";
        request.extend([0, 0, 0, 83, 0, 0, 0, 11]);
        request.extend(algorithm);
        request.extend([0, 0, 0, 64]);
        request.extend([0; 64]);
        Ok(request)
    }
}

#[tokio::test]
async fn unknown_keys_get_in_only_where_allowed() {
    let mut upstream = Upstream::start().await;
    let key = new_key();
    let lax = start(&upstream.url, |o| o.key_resolver = Some(directory(&key))).await;
    let mut client = lax.connect().await;
    assert!(login_with(&mut client, &new_key()).await);
    let _channel = shell(&client).await;
    upstream.peer().await.hello().await;

    let strict = start(&upstream.url, |o| {
        o.key_resolver = Some(directory(&key));
        o.require_resolver = true;
    })
    .await;
    let mut client = strict.connect().await;
    assert!(!login_with(&mut client, &new_key()).await);
    // Neither is there a way around the key.
    let auth = client.authenticate_password("alice", "pw").await.unwrap(); // pragma: allowlist secret
    let AuthResult::Failure {
        remaining_methods, ..
    } = auth
    else {
        panic!("logged in with a password");
    };
    let methods: Vec<_> = remaining_methods.iter().copied().collect();
    assert_eq!(methods, [russh::MethodKind::PublicKey]);
    let auth = client
        .authenticate_keyboard_interactive_start("alice", None)
        .await
        .unwrap();
    assert!(!matches!(auth, KeyboardInteractiveAuthResponse::Success));
    assert!(login_with(&mut client, &key).await);
}

#[tokio::test]
async fn a_failing_resolver_lets_nobody_in() {
    let upstream = Upstream::start().await;
    let key = new_key();
    let gateway = start(&upstream.url, |o| o.key_resolver = Some(directory(&key))).await;
    let mut client = gateway.connect().await;
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    let auth = client.authenticate_publickey("broken", key).await.unwrap();
    assert_ne!(auth, AuthResult::Success);

    // An identity without a subject cannot be passed on.
    let key = new_key();
    let nameless = Directory {
        fingerprint: fingerprint(&key),
        subject: "",
    };
    let gateway = start(&upstream.url, |o| o.key_resolver = Some(Arc::new(nameless))).await;
    let mut client = gateway.connect().await;
    assert!(!login_with(&mut client, &key).await);
}

#[tokio::test]
async fn login_attempts_are_limited() {
    let upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| {
        o.key_resolver = Some(directory(&new_key()));
        o.require_resolver = true;
        o.limits.max_auth_attempts = 2;
    })
    .await;
    let mut client = gateway.connect().await;
    let mut attempts = 0;
    while attempts < 10 {
        let key = PrivateKeyWithHashAlg::new(Arc::new(new_key()), None);
        match client.authenticate_publickey("alice", key).await {
            Ok(AuthResult::Success) => panic!("logged in"),
            Ok(_) => attempts += 1,
            Err(_) => break,
        }
    }
    // The client counts the disconnection as one more refusal.
    assert!(attempts <= 3, "{attempts} attempts");
}

#[tokio::test]
async fn sessions_per_connection_are_limited() {
    let upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| o.limits.max_channels_per_connection = 1).await;
    let client = gateway.login().await;
    let _first = client.channel_open_session().await.unwrap();
    assert!(client.channel_open_session().await.is_err());
}

#[tokio::test]
async fn a_new_size_and_a_closed_channel_leave_the_connection_usable() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    for text in [b"one", b"two"] {
        let mut channel = shell(&client).await;
        expect_reply(&mut channel, true).await;
        let mut peer = upstream.peer().await;
        peer.hello().await;
        channel.window_change(100, 40, 0, 0).await.unwrap();
        channel.data(&text[..]).await.unwrap();
        peer.expect(text).await;
        channel.close().await.unwrap();
        peer.expect_hangup().await;
    }
}

#[tokio::test]
async fn reconnects_with_a_banner() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    let mut channel = shell(&client).await;
    expect_reply(&mut channel, true).await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.drop_connection();
    expect_output(&mut channel, RECONNECTING).await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    peer.send(b"back").await;
    expect_output(&mut channel, b"back").await;
}

#[tokio::test]
async fn a_client_that_leaves_ends_the_websocket() {
    let mut upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    for eof in [true, false] {
        let client = gateway.login().await;
        let mut channel = shell(&client).await;
        expect_reply(&mut channel, true).await;
        let mut peer = upstream.peer().await;
        peer.hello().await;
        if eof {
            channel.eof().await.unwrap();
            assert_eq!(ending(&mut channel).await, Some(0));
        } else {
            drop(channel);
            drop(client);
        }
        peer.expect_hangup().await;
    }
}

#[tokio::test]
async fn strangers_are_cut_off() {
    let upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |_| {}).await;
    let mut raw = TcpStream::connect(gateway.address).await.unwrap();
    raw.write_all(b"NOT-SSH garbage\r\n\r\n").await.unwrap();
    raw.shutdown().await.unwrap();
    read_to_hangup(&mut raw).await;

    let hasty = start(&upstream.url, |o| {
        o.limits.handshake_timeout = Duration::from_millis(300);
    })
    .await;
    // Says nothing at all.
    let mut raw = TcpStream::connect(hasty.address).await.unwrap();
    read_to_hangup(&mut raw).await;
    // Logs in, and never asks for a shell.
    let client = hasty.login().await;
    let mut channel = client.channel_open_session().await.unwrap();
    ending(&mut channel).await;
    let closed = async {
        while !client.is_closed() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    soon("disconnect", closed).await;
}

#[tokio::test]
async fn shutdown_ends_every_session() {
    let mut upstream = Upstream::start().await;
    let mut gateway = start(&upstream.url, |_| {}).await;
    let client = gateway.login().await;
    let mut channel = shell(&client).await;
    let mut peer = upstream.peer().await;
    peer.hello().await;
    // This one only ever asked for a terminal.
    let mut waiting = client.channel_open_session().await.unwrap();
    waiting
        .request_pty(true, "xterm", 80, 24, 0, 0, &[])
        .await
        .unwrap();
    expect_reply(&mut waiting, true).await;
    drop(gateway.stop.take());
    ending(&mut channel).await;
    ending(&mut waiting).await;
    peer.expect_hangup().await;
}

#[tokio::test]
async fn uses_the_host_key_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host_key");
    let key = new_key();
    key.write_openssh_file(&path, LineEnding::LF).unwrap();
    let upstream = Upstream::start().await;
    let gateway = start(&upstream.url, |o| o.server_key = Some(path.clone())).await;
    assert_eq!(gateway.fingerprint, fingerprint(&key));
    gateway.login().await;

    // Without a file, every gateway has its own.
    let first = start(&upstream.url, |_| {}).await;
    let second = start(&upstream.url, |_| {}).await;
    assert_ne!(first.fingerprint, second.fingerprint);

    for (path, want) in [
        (dir.path().join("none"), "SSH host key not found"),
        (dir.path().to_owned(), "SSH host key path is not a file"),
    ] {
        let options = SshGatewayOptions {
            server_key: Some(path),
            ..SshGatewayOptions::default()
        };
        let error = SshWsGateway::new(&upstream.url, options).unwrap_err();
        assert!(error.to_string().starts_with(want), "{error}");
    }
}

#[tokio::test]
async fn only_loopback_unless_keys_are_required() {
    let url = "ws://upstream.invalid/ws";
    let key = new_key();
    let start = |resolver: bool, required: bool, allowed: bool| {
        let options = SshGatewayOptions {
            key_resolver: resolver.then(|| directory(&key)),
            require_resolver: required,
            allow_unauthenticated: allowed,
            ..SshGatewayOptions::default()
        };
        let gateway = SshWsGateway::new(url, options).unwrap();
        async move { gateway.start("0.0.0.0", 0).await }
    };
    for (resolver, required, allowed, want) in [
        (false, false, false, false),
        (true, false, false, false),
        (true, true, false, true),
        (false, false, true, true),
    ] {
        match start(resolver, required, allowed).await {
            Ok(_) => assert!(want),
            Err(error) => {
                assert!(!want, "{error}");
                let message = error.to_string();
                assert!(message.starts_with("refusing to start an unauthenticated SSH gateway"));
            }
        }
    }
}
