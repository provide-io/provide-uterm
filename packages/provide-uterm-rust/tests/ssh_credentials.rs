// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of what an ssh session logs in with: what its
//! settings hold, and never what the account the server runs as could use.

// An agent is a Unix socket.
#![cfg(all(test, unix))]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

mod server_support;

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use provide_uterm::connectors::build;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{key::safe_rng, Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, VerifiedPublicKey};
use russh::MethodSet;
use serde_json::{json, Value};
use server_support::golden;
use tokio::net::TcpListener;

/// Set in the process that has credentials lying about.
const SURROUNDED: &str = "UTERM_TEST_SURROUNDED";

/// What a client offered.
#[derive(Debug, Default)]
struct Offered {
    keys: Vec<PublicKey>,
    passwords: Vec<String>,
}

/// The authentication methods asked for so far. The library's server hands its
/// handler only those it knows, and Kerberos is not among them, but its log
/// names every one that comes in.
static METHODS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Requests;

impl log::Log for Requests {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = record.args().to_string();
        if let Some(request) = line.strip_prefix(r#"name: "ada" "ssh-connection" ""#) {
            let method = request.trim_end_matches('"').to_owned();
            METHODS.lock().unwrap().push(method);
        }
    }

    fn flush(&self) {}
}

/// Lets nobody in, and so sees all there is.
struct Refuses(Arc<Mutex<Offered>>);

impl server::Handler for Refuses {
    type Error = russh::Error;

    fn auth_publickey(
        &mut self,
        _: &str,
        key: VerifiedPublicKey<'_>,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> {
        self.0.lock().unwrap().keys.push(key.public_key.clone());
        std::future::ready(Ok(Auth::reject()))
    }

    fn auth_password(
        &mut self,
        _: &str,
        password: &str,
    ) -> impl std::future::Future<Output = Result<Auth, Self::Error>> {
        self.0.lock().unwrap().passwords.push(password.to_owned());
        std::future::ready(Ok(Auth::reject()))
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn pem(key: &PrivateKey) -> String {
    key.to_openssh(LineEnding::LF).unwrap().to_string()
}

#[test]
fn only_a_sessions_own_credentials_are_offered() {
    let home = tempfile::tempdir().unwrap();
    let ssh = home.path().join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    for name in ["id_ed25519", "id_rsa", "id_ecdsa"] {
        std::fs::write(ssh.join(name), pem(&new_key())).unwrap();
    }
    let agent = home.path().join("agent");
    let listener = UnixListener::bind(&agent).unwrap();
    listener.set_nonblocking(true).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["surrounded_by_credentials", "--exact", "--nocapture"])
        .env(SURROUNDED, "1")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("SSH_AUTH_SOCK", &agent)
        .env("KRB5CCNAME", home.path().join("tickets"))
        .status()
        .unwrap();
    assert!(status.success());
    let asked = listener.accept();
    assert!(asked.is_err(), "the agent was asked");
}

/// The other half of the test above, in a process of its own.
#[tokio::test]
async fn surrounded_by_credentials() {
    if std::env::var_os(SURROUNDED).is_none() {
        return;
    }
    log::set_logger(&Requests).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
    let home = std::env::var("HOME").unwrap();
    assert!(Path::new(&home).join(".ssh/id_ed25519").exists());
    let corpus = golden("security_connectors");
    let cases = corpus["ssh_credentials"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for case in cases {
        let keys: Vec<(&Value, PrivateKey)> = case["client_keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| (name, new_key()))
            .collect();
        METHODS.lock().unwrap().clear();
        let offered = attempt(&keys, &case["password"]).await;
        let methods = std::mem::take(&mut *METHODS.lock().unwrap());
        // Every request is accounted for, so the log is still understood.
        for (method, offers) in [
            ("publickey", offered.keys.len()),
            ("password", offered.passwords.len()),
        ] {
            let asked = methods.iter().any(|asked| asked == method);
            assert_eq!(asked, offers > 0, "{method}: {methods:?}");
        }
        let is_other = |method: &&String| !matches!(method.as_str(), "publickey" | "password");
        let others: Vec<&String> = methods.iter().filter(is_other).collect();
        let named: Vec<&Value> = offered
            .keys
            .iter()
            .map(|key| {
                let own = keys.iter().find(|(_, own)| {
                    let own = own.public_key().key_data();
                    own == key.key_data()
                });
                own.unwrap_or_else(|| panic!("a stranger's key: {key:?}")).0
            })
            .collect();
        let seen = json!({
            // The test's agent was not asked, which the parent looks at.
            "agent": false,
            "kerberos": methods.iter().any(|method| method == "gssapi-with-mic"),
            "keys": named,
            "password": offered.passwords.first(),
        });
        assert_eq!(case["offered"], seen, "{}", case["name"]);
        assert!(offered.passwords.len() <= 1);
        assert!(others.is_empty(), "{others:?}");
    }
}

async fn attempt(keys: &[(&Value, PrivateKey)], password: &Value) -> Offered {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let offered = Arc::new(Mutex::new(Offered::default()));
    let seen = Arc::clone(&offered);
    let server = tokio::spawn(async move {
        let mut config = server::Config::default();
        config.keys = vec![new_key()];
        config.auth_rejection_time = Duration::ZERO;
        // Kerberos is on offer to whoever would take it.
        config.methods = MethodSet::client_supported();
        let (stream, _) = listener.accept().await.unwrap();
        let running = server::run_stream(Arc::new(config), stream, Refuses(seen)).await;
        let _ = running.unwrap().await;
    });
    let mut config = json!({
        "host": "127.0.0.1", "port": port, "username": "ada", "insecure_no_host_check": true,
    });
    if !keys.is_empty() {
        config["client_keys"] = keys.iter().map(|(_, key)| pem(key)).collect();
    }
    if !password.is_null() {
        config["password"] = password.clone();
    }
    let connector = build("s", "S", "ssh", config.as_object().unwrap()).unwrap();
    assert!(connector.start().await.is_err(), "nobody is let in");
    // Each offer was answered before the client could give up. One with nothing
    // to offer does not even call.
    server.abort();
    let offered = std::mem::take(&mut *offered.lock().unwrap());
    offered
}
