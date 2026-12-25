// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Input from browsers of every role through the policy gate to the worker,
//! with approvals decided along the way. A viewer never reaches the worker,
//! and neither does a command the gate denies.

#![no_main]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use libfuzzer_sys::fuzz_target;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::{
    BrowserConn, InputOutcome, PolicyAction, PolicyContext, PolicyDecision, PolicyGate,
    PolicyGateError, Role, SocketError, TermHub, TermHubConfig, WorkerConn, WorkerSocket,
};
use tokio::runtime::Builder;

struct Gate;

#[async_trait]
impl PolicyGate for Gate {
    async fn intercept_input(
        &self,
        data: &str,
        _: &PolicyContext,
    ) -> Result<PolicyDecision, PolicyGateError> {
        Ok(PolicyDecision::new(if data.contains('!') {
            PolicyAction::Deny
        } else if data.contains('?') {
            PolicyAction::Hold
        } else {
            PolicyAction::Allow
        }))
    }
}

struct Sink(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl WorkerSocket for Sink {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.0.lock().expect("a lock").push(payload.to_owned());
        Ok(())
    }
}

fuzz_target!(|steps: Vec<(u8, &str)>| {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let hub = TermHub::new(TermHubConfig {
            policy_gate: Some(Arc::new(Gate)),
            ..TermHubConfig::default()
        })
        .expect("a hub");
        let sent = Arc::new(Mutex::new(Vec::new()));
        let worker = WorkerConn::new(Sink(Arc::clone(&sent)));
        hub.register_worker("w", &worker, false)
            .await
            .expect("a worker");
        hub.set_input_mode("w", InputMode::Open)
            .await
            .expect("a mode");
        let mut browsers = Vec::new();
        for role in [Role::Viewer, Role::Operator] {
            let ws = BrowserConn::recipient(None);
            hub.register_browser("w", &ws, role, false)
                .await
                .expect("a browser");
            browsers.push(ws);
        }
        for (step, data) in steps {
            match step % 5 {
                0 => {
                    let got = hub.submit_browser_input("w", &browsers[0], data).await;
                    assert!(matches!(
                        got,
                        Ok(InputOutcome::InvalidOwner | InputOutcome::Ignored)
                    ));
                }
                1 | 2 => {
                    hub.submit_browser_input("w", &browsers[1], data)
                        .await
                        .expect("a gate");
                }
                decide => {
                    for request in hub.approvals().pending_approvals() {
                        hub.resolve_approval(&request.id, decide == 3, Some(data), None)
                            .await;
                    }
                }
            }
        }
        for payload in sent.lock().expect("a lock").iter() {
            assert!(!payload.contains('!') || payload.contains('?'));
        }
    });
});
