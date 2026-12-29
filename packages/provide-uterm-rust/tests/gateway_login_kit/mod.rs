// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A server with a gateway in front of it, and an SSH client that visits.
//! Include it beside `server_support` and `server_ws_kit`.

#![cfg(test)]
// Reason: a module that test binaries share.
#![allow(dead_code, unreachable_pub)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use provide_uterm::gateway::{GatewayKeys, SshGateway};
use provide_uterm::server::MemoryRegistry;
use provide_uterm::serverconfig::{ConfigValue, GatewayConfig};
use russh::client::{self, AuthResult, DisconnectReason, Handle, Msg};
use russh::keys::{key::safe_rng, Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::{Channel, ChannelMsg};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::server_support::{builder, config, session, token, within, TestServer};
use super::server_ws_kit::Peer;

/// A server, and the gateway `office` in front of it.
pub struct Live {
    pub server: TestServer,
    pub host_key: String,
    pub port: u16,
    _directory: TempDir,
    pub keys: GatewayKeys,
    pub stop: Option<oneshot::Sender<()>>,
}

impl Live {
    pub async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let keys = GatewayKeys::create(directory.path()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut config = config();
        config.server.public_base_url.clone_from(&url);
        let gateway = json!({"id": "office", "public_key": keys.public_pem().unwrap()});
        let gateway = GatewayConfig::from_value(&ConfigValue::from(&gateway)).unwrap();
        config.auth.gateways = vec![gateway];
        // A server takes no pass from before its start, nor from as long after
        // it as a gateway's clock may be ahead.
        config.auth.clock_skew_seconds = 0;
        for (id, owner, visibility) in [
            ("lobby", "nobody", "public"),
            ("alices", "alice", "private"),
            ("bobs", "bob", "private"),
        ] {
            config.sessions.push(session(id, Some(owner), visibility));
        }
        let registry = Arc::new(MemoryRegistry::new());
        let server = builder(config, &registry).build();
        let server = TestServer::on(listener, server, registry);
        let host_key = keys.host_key_fingerprint();
        let known = GatewayKeys::load(directory.path()).unwrap();
        let (port, stop) = open(&url, keys).await;
        next_second().await;
        Self {
            server,
            host_key,
            port,
            _directory: directory,
            keys: known,
            stop: Some(stop),
        }
    }

    /// Registers `key` for somebody who is signed in at the web page.
    pub async fn add_key(&self, key: &PrivateKey, subject: &str, role: &str) {
        let body = json!({"public_key": key.public_key().to_openssh().unwrap(), "name": "laptop"});
        let who = token(subject, role, json!({}));
        let added = self.server.send("POST", "/api/ssh-keys", &who, Some(&body));
        let added = added.await;
        assert_eq!(added.status, 200, "{}", added.body);
    }

    pub async fn remove_key(&self, key: &PrivateKey) {
        let path = format!("/api/ssh-keys/{}", fingerprint(key).replace('/', "%2F"));
        let who = token("alice", "operator", json!({}));
        let removed = self.server.send("DELETE", &path, &who, None).await;
        assert_eq!(removed.status, 200, "{}", removed.body);
    }

    pub async fn connect(&self) -> Visitor {
        Visitor::connect(self.port, &self.host_key).await
    }

    /// Logged in with `key`, which must be known.
    pub async fn login(&self, key: &PrivateKey, user: &str) -> Visitor {
        let mut visitor = self.connect().await;
        assert!(visitor.tries(key, user).await);
        visitor
    }
}

async fn next_second() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let passed = Duration::from_nanos(now.subsec_nanos().into());
    tokio::time::sleep(Duration::from_secs(1).saturating_sub(passed)).await;
}

/// Opens a gateway with `keys` in front of `url`.
pub async fn open(url: &str, keys: GatewayKeys) -> (u16, oneshot::Sender<()>) {
    let gateway = SshGateway::new(url, "office", keys, None).unwrap();
    assert_eq!(gateway.server_url(), url);
    let listener = gateway.listen("127.0.0.1", 0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let stopped = async {
            let _ = stopped.await;
        };
        gateway.serve(listener, stopped).await.unwrap();
    });
    (port, stop)
}

pub fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn fingerprint(key: &PrivateKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// What a client was told before it got in, or instead.
#[derive(Default)]
struct Told {
    banners: Vec<String>,
    goodbye: Option<String>,
}

pub struct Client {
    host_key: String,
    told: Arc<Mutex<Told>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> {
        let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return std::future::ready(Ok(false));
        };
        std::future::ready(Ok(
            key.fingerprint(HashAlg::Sha256).to_string() == self.host_key
        ))
    }

    fn auth_banner(
        &mut self,
        text: &str,
        _: &mut client::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.banners.push(text.to_owned());
        std::future::ready(Ok(()))
    }

    fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        if let DisconnectReason::ReceivedDisconnect(info) = reason {
            let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
            told.goodbye = Some(info.message);
        }
        std::future::ready(Ok(()))
    }
}

/// An SSH client that knows the gateway.
pub struct Visitor {
    pub handle: Handle<Client>,
    told: Arc<Mutex<Told>>,
}

impl Visitor {
    pub async fn connect(port: u16, host_key: &str) -> Self {
        let told: Arc<Mutex<Told>> = Arc::default();
        let client = Client {
            host_key: host_key.to_owned(),
            told: Arc::clone(&told),
        };
        let config = Arc::new(client::Config::default());
        let handle = client::connect(config, ("127.0.0.1", port), client);
        let handle = within(handle).await.unwrap();
        Self { handle, told }
    }

    pub async fn try_key(&mut self, key: &PrivateKey, user: &str) -> Result<bool, russh::Error> {
        let hash = matches!(key.algorithm(), Algorithm::Rsa { .. }).then_some(HashAlg::Sha256);
        let key = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), hash);
        let tried = within(self.handle.authenticate_publickey(user, key)).await?;
        Ok(tried == AuthResult::Success)
    }

    pub async fn tries(&mut self, key: &PrivateKey, user: &str) -> bool {
        self.try_key(key, user).await.unwrap()
    }

    pub fn banners(&self) -> Vec<String> {
        self.told().banners.clone()
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why it was sent away.
    pub async fn goodbye(&self) -> String {
        within(async {
            loop {
                if let Some(text) = self.told().goodbye.clone() {
                    return text;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
    }

    pub async fn shell(&self) -> Shell {
        self.shell_with(false).await
    }

    pub async fn shell_with(&self, truecolor: bool) -> Shell {
        let channel = within(self.handle.channel_open_session()).await.unwrap();
        channel
            .request_pty(true, "xterm-256color", 80, 3, 0, 0, &[])
            .await
            .unwrap();
        if truecolor {
            channel
                .set_env(true, "COLORTERM", "truecolor")
                .await
                .unwrap();
        }
        channel.request_shell(true).await.unwrap();
        Shell {
            channel,
            unread: Vec::new(),
            status: None,
        }
    }
}

pub struct Shell {
    pub channel: Channel<Msg>,
    unread: Vec<u8>,
    status: Option<u32>,
}

impl Shell {
    /// Reads on; `false` at the end.
    async fn more(&mut self) -> bool {
        match within(self.channel.wait()).await {
            Some(ChannelMsg::Data { data }) => self.unread.extend_from_slice(&data),
            Some(ChannelMsg::ExitStatus { exit_status }) => self.status = Some(exit_status),
            Some(_) => {}
            None => return false,
        }
        true
    }

    /// All that is shown up to and with `text`.
    pub async fn until(&mut self, text: &str) -> String {
        loop {
            let seen = String::from_utf8_lossy(&self.unread).into_owned();
            if let Some(at) = seen.find(text) {
                let (seen, _) = seen.split_at(at + text.len());
                self.unread.drain(..seen.len());
                return seen.to_owned();
            }
            assert!(self.more().await, "it ended after {seen:?}");
        }
    }

    /// The rest of it, and the exit status.
    pub async fn end(mut self) -> (String, Option<u32>) {
        while self.more().await {}
        let rest = String::from_utf8(self.unread).unwrap();
        (rest, self.status)
    }

    pub async fn types(&self, text: &str) {
        self.channel.data(text.as_bytes()).await.unwrap();
    }
}

pub async fn typed(worker: &mut Peer, text: &str) {
    let mut seen = String::new();
    while !seen.contains(text) {
        let frame = worker.until("term").await;
        seen.push_str(frame["data"].as_str().unwrap());
    }
}

pub async fn prints(worker: &mut Peer, text: &str) {
    worker.send(json!({"type": "term", "data": text})).await;
}
