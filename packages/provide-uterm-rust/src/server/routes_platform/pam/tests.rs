// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Adoption, which needs a stand-in for root and `/proc`. The rest is tested
//! over the socket, in `tests/server_platform_pam.rs`.

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

use super::*;
use crate::hub::new_real_clock;
use crate::server::{MemoryRegistry, ServerBuilder, ServerCore};
use crate::serverconfig::UtermServerConfig;

const STARTED: StartTicks = |pid| (pid < 100).then_some(pid * 10);

#[tokio::test]
async fn logins_that_opened_while_the_server_was_down_are_found() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    for pid in [7, 8, 100] {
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
    let core = ServerCore::new(&config, new_real_clock(), |_| {}).unwrap();
    let registry = Arc::new(MemoryRegistry::new());
    let server = ServerBuilder::new(config, core, Arc::<MemoryRegistry>::clone(&registry)).build();
    let me = std::fs::metadata(path).unwrap().uid();
    let owners = Owners {
        directory: [me, me],
        record: me,
    };
    let integration = Integration::new(server.state().clone(), STARTED, owners);

    integration.adopt().await;
    let made = ["create pam-ada-capture-7-70", "create pam-ada-capture-8-80"];
    assert_eq!(registry.calls(), made);
    // They are known now, so nothing happens twice.
    integration.adopt().await;
    assert_eq!(registry.calls(), made);
    // A close finds an adopted login like any other.
    let close = json!({"event": "close", "username": "ada", "pid": 7});
    let close = crate::pty::parse_event(close.to_string().as_bytes()).unwrap();
    integration.handle(close).await;
    assert_eq!(registry.calls()[2..], ["delete pam-ada-capture-7-70"]);
}
