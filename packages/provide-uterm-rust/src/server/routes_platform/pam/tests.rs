// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Adoption, which needs a stand-in for root and `/proc`. The rest is tested
//! over the socket, in `tests/server_platform_pam.rs`.

use std::net::IpAddr;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

use async_trait::async_trait;

use super::*;
use crate::hub::new_real_clock;
use crate::server::{MemoryRegistry, ServerBuilder, ServerCore, SessionRegistry as _};
use crate::serverauth::{Egress, Resolver};
use crate::serverconfig::{EgressProxy, UtermServerConfig};

/// The reference's corpus of what a webhook's answer is worth.
pub(super) fn answers() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/webhookanswers_golden.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The answers of `webhook` at the limit, and whether each is taken.
pub(super) fn asking(webhook: &str) -> Vec<(String, bool)> {
    let corpus = answers();
    let rows = corpus["answer_limit"].as_array().unwrap().iter();
    let rows = rows.filter(|row| row["webhook"] == webhook).map(|row| {
        let mut body = row["body"].as_str().unwrap().to_owned();
        let padded = usize::try_from(row["padded_to"].as_u64().unwrap()).unwrap();
        body.extend(std::iter::repeat_n(' ', padded.saturating_sub(body.len())));
        (body, row["taken"] == true)
    });
    let rows: Vec<_> = rows.collect();
    assert_eq!(rows.len(), 3);
    rows
}

struct Fixed(Vec<IpAddr>);

#[async_trait]
impl Resolver for Fixed {
    async fn resolve(&self, _: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok(self.0.clone())
    }
}

/// The way out where every name has these addresses.
pub(super) fn reaching(resolved: &Value, proxy: Option<&str>) -> Egress {
    let resolved = resolved.as_array().unwrap().iter();
    let resolved = resolved.map(|address| address.as_str().unwrap().parse().unwrap());
    let proxy = proxy.map(|url| EgressProxy::parse(url).unwrap());
    Egress::new(Arc::new(Fixed(resolved.collect())), proxy)
}

/// Serves on loopback and gives the URL.
pub(super) async fn serve(router: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

const STARTED: StartTicks = |pid| (pid < 100).then_some(pid * 10);

/// Records of the logins with these pids, and a server that looks there.
struct Down {
    _directory: tempfile::TempDir,
    registry: Arc<MemoryRegistry>,
    integration: Integration,
}

fn down(pids: &[i64], change: impl FnOnce(&mut PamConfig)) -> Down {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    for pid in pids {
        let socket = path.join(format!("uterm-cap-{pid}.sock"));
        let record = json!({
            "event": "open", "mode": "capture", "username": "ada", "tty": "pts/1",
            "pid": pid, "start_ticks": pid * 10, "capture_socket": socket,
        });
        let file = path.join(format!("uterm-cap-{pid}.login"));
        std::fs::write(&file, record.to_string()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let mut config = UtermServerConfig::default();
    config.pam.mode = PamMode::Capture;
    config.pam.capture_socket_dir = Some(path.to_str().unwrap().to_owned());
    change(&mut config.pam);
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    let server = ServerBuilder::new(config, core, Arc::<MemoryRegistry>::clone(&registry)).build();
    let me = std::fs::metadata(path).unwrap().uid();
    let owners = Owners {
        directory: [me, me],
        record: me,
    };
    let integration = Integration::new(server.state().clone(), STARTED, owners);
    Down {
        _directory: directory,
        registry,
        integration,
    }
}

fn event(event: &Value) -> PamEvent {
    crate::pty::parse_event(event.to_string().as_bytes()).unwrap()
}

#[tokio::test]
async fn logins_that_opened_while_the_server_was_down_are_found() {
    let server = down(&[7, 8, 100], |_| ());
    server.integration.adopt().await;
    let made = ["create pam-ada-capture-7-70", "create pam-ada-capture-8-80"];
    assert_eq!(server.registry.calls(), made);
    // They are known now, so nothing happens twice.
    server.integration.adopt().await;
    assert_eq!(server.registry.calls(), made);
    // A close finds an adopted login like any other.
    let close = json!({"event": "close", "username": "ada", "pid": 7});
    server.integration.handle(event(&close)).await;
    assert_eq!(
        server.registry.calls()[2..],
        ["delete pam-ada-capture-7-70"]
    );
}

/// Its process has ended by the time its close is heard, so only what was
/// remembered says which session that was.
#[tokio::test]
async fn a_login_restored_from_its_file_is_closed_like_any_other() {
    let mut server = down(&[7], |_| ());
    let restored = json!({"session_id": "pam-ada-capture-7-70"});
    let restored = restored.as_object().unwrap().clone();
    server.registry.create(restored).await.unwrap();
    server.integration.adopt().await;
    assert_eq!(server.registry.calls(), ["create pam-ada-capture-7-70"]);
    server.integration.logins.get_mut().start_ticks = |_| None;
    let close = json!({"event": "close", "username": "ada", "pid": 7});
    server.integration.handle(event(&close)).await;
    assert_eq!(
        server.registry.calls()[1..],
        ["delete pam-ada-capture-7-70"]
    );
}

/// The answer would give away whatever else has that id.
#[tokio::test]
async fn nobody_is_asked_whose_a_session_is_that_was_not_made() {
    let asked = |taken: bool| async move {
        let server = down(&[], |pam| pam.capture_owner = CaptureOwner::Hook);
        if taken {
            let other = json!({"session_id": "pam-ada-capture-7-70"});
            let other = other.as_object().unwrap().clone();
            server.registry.create(other).await.unwrap();
        }
        let directory = server.integration.pam().capture_socket_dir.clone().unwrap();
        let open = json!({
            "event": "open", "mode": "capture", "username": "ada", "pid": 7,
            "capture_socket": format!("{directory}/uterm-cap-7.sock"),
        });
        server.integration.handle(event(&open)).await;
        let questions = lock(&server.integration.questions).len();
        questions
    };
    assert_eq!(asked(false).await, 1);
    assert_eq!(asked(true).await, 0);
}

#[tokio::test]
async fn failed_adoption_leaves_no_login_and_can_be_retried() {
    let server = down(&[7], |_| ());
    let open = event(&json!({"event":"open","mode":"capture","username":"ada","pid":7}));
    let id = "pam-ada-capture-7-70";
    server
        .registry
        .fail_next(RegistryError::Conflict("full".into()));
    server.integration.adopt().await;
    assert!(!server.integration.logins.lock().await.is_open(&open, id));
    server.integration.adopt().await;
    assert!(server.integration.logins.lock().await.is_open(&open, id));
    assert_eq!(server.registry.calls(), ["create pam-ada-capture-7-70"; 2]);
}
