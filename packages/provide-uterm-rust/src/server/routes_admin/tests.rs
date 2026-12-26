// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tests of what only this module can reach.

use std::sync::Arc;

use proptest::prelude::*;

use super::approvals::{sweep, SWEEP_INTERVAL};
use crate::hub::{ApprovalRequest, ApprovalStatus, Clock as _, ManualClock};
use crate::server::body::python_int;
use crate::server::{MemoryRegistry, ServerBuilder, ServerCore};
use crate::serverconfig::UtermServerConfig;

#[test]
fn python_int_reads_what_int_reads() {
    // uv run python -c "for t in ('7',' +1_0\n','-3','','1__0','_1','1_','٣','0x1','1.0'): ..."
    for (text, value) in [("7", 7), (" +1_0\n", 10), ("-3", -3)] {
        assert_eq!(python_int(text), Some(value), "{text:?}");
    }
    for text in ["", "1__0", "_1", "1_", "0x1", "1.0", "-", "+-1"] {
        assert_eq!(python_int(text), None, "{text:?}");
    }
    assert_eq!(python_int(&"9".repeat(40)), Some(i64::MAX));
}

proptest! {
    #[test]
    fn python_int_agrees_with_rust(value in any::<i64>(), junk in ".{0,8}") {
        prop_assume!(value != i64::MIN);
        prop_assert_eq!(python_int(&value.to_string()), Some(value));
        let _ = python_int(&junk);
    }
}

#[tokio::test(start_paused = true)]
async fn the_sweep_expires_overdue_requests_and_stops_when_told() {
    let clock = Arc::new(ManualClock::new(1000.0));
    let config = UtermServerConfig::default();
    let core = ServerCore::new(&config, clock.clone(), |_| {}).unwrap();
    let hub = core.hub.clone();
    let server = ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new())).build();
    let add = |id: &str, expires_at: f64| {
        let request = ApprovalRequest {
            id: id.to_owned(),
            worker_id: "w".to_owned(),
            submitter_id: "alice".to_owned(),
            submitter_tenant_id: None,
            command: "ls".to_owned(),
            status: ApprovalStatus::Pending,
            created_at: clock.wall(),
            expires_at,
            group_id: None,
            is_fanout: false,
            worker_ids: Vec::new(),
            revision: 0,
            origin_browser: None,
            origin_generation: None,
        };
        hub.approvals().add(request).unwrap();
    };
    add("soon", 1010.0);
    add("later", 9000.0);
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let sweeping = tokio::spawn(sweep(server.state().clone(), stopped));

    clock.set_wall(1011.0);
    tokio::time::sleep(SWEEP_INTERVAL + SWEEP_INTERVAL / 2).await;
    let soon = hub.approvals().get("soon").map(|request| request.status);
    assert_ne!(soon, Some(ApprovalStatus::Pending));
    let later = hub.approvals().get("later").map(|request| request.status);
    assert_eq!(later, Some(ApprovalStatus::Pending));

    stop.send(true).unwrap();
    sweeping.await.unwrap();
}
