// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use serde_json::{json, Value};

use super::frame::http;
use super::share::shared_session;
use super::{sweep_once, TunnelMessage};
use crate::hub::ManualClock;
use crate::pycompat::nestingcorpus;
use crate::server::{MemoryRegistry, ServerBuilder, ServerCore};
use crate::serverconfig::UtermServerConfig;
use crate::tunnel::TokenRecord;

/// Only what has expired goes, and an invite goes with the tokens it is for.
#[test]
fn expired_tokens_are_forgotten() {
    let mut config = UtermServerConfig::default();
    config.sessions.clear();
    let clock = Arc::new(ManualClock::new(1000.0));
    clock.set_step(0.0);
    let core = ServerCore::new(&config, Arc::<ManualClock>::clone(&clock), |_| {}).unwrap();
    let server = ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new())).build();
    let state = server.state();
    for (id, expires_at) in [("old", 1010.0), ("new", 1020.0)] {
        let record = TokenRecord {
            worker_token_hash: format!("{id}-worker"),
            share_token_hash: format!("{id}-share"),
            control_token_hash: format!("{id}-control"),
            created_at: 1000.0,
            expires_at,
            issued_ip: None,
            tunnel_type: "terminal".to_owned(),
            share_page: "session".to_owned(),
        };
        state.tunnels.put_token(id, record);
    }
    let left = |wall: f64| {
        clock.set_wall(wall);
        sweep_once(state);
        ["old", "new"].map(|id| state.tunnels.get_token(id).is_some())
    };
    assert_eq!(left(1010.0), [true, true]);
    assert_eq!(left(1015.0), [false, true]);
    assert_eq!(left(1021.0), [false, false]);
}

/// The share cookie of a session opens its pages wherever they are.
#[test]
fn share_paths_golden() {
    let golden: Value = serde_json::from_str(include_str!(
        "../../../../provide-uterm-ts/testdata/security_identity_golden.json"
    ))
    .unwrap();
    let rows = golden["share_paths"].as_array().unwrap();
    assert_eq!(rows.len(), 55);
    for row in rows {
        let config = json!({"ui": {"app_path": row["app_path"]}});
        let config = UtermServerConfig::from_value(&(&config).into()).unwrap();
        let found = shared_session(&config.ui.app_path, row["path"].as_str().unwrap());
        assert_eq!(json!(found), row["session"], "{row}");
    }
}

#[test]
fn an_http_message_nests_as_deep_as_a_frame_may() {
    for (text, want) in nestingcorpus::door("tunnel_http") {
        let got = match http(text.as_bytes()) {
            TunnelMessage::Http(message) => json!({"type": message["type"]}),
            _ => Value::Null,
        };
        assert_eq!(got, want);
    }
}
