// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How long a session has its graphical console.

#![cfg(test)]

mod hub_kit;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use hub_kit::*;
use provide_uterm::gui::{GraphicalSession, GuiError, RgbaImage};
use provide_uterm::hub::*;

struct Console(Arc<AtomicU32>);

impl GraphicalSession for Console {
    fn screenshot(&self) -> Result<RgbaImage, GuiError> {
        Err(GuiError::Session("no screen".to_owned()))
    }

    fn inject_pointer(&self, _: i64, _: i64, _: u8) -> Result<(), GuiError> {
        Ok(())
    }

    fn inject_key(&self, _: u32, _: bool) -> Result<(), GuiError> {
        Ok(())
    }

    fn close(&self) -> Result<(), GuiError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn removing_a_worker_closes_its_console() {
    let kit = kit();
    let closed = Arc::new(AtomicU32::new(0));
    kit.hub.get_or_create("w");
    let console = Arc::new(Console(Arc::clone(&closed)));
    let registry = kit.hub.registry();
    let end = registry.session_end("w");
    let replaced = registry.attach_console("w", console, &end).unwrap();
    assert!(replaced.is_none() && registry.graphical_session("w").is_some());
    kit.hub.prune_if_idle("w");
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    let console = Arc::new(Console(closed));
    assert!(registry.attach_console("w", console, &end).is_err());
}

/// The console stays for whoever is there and goes with its session.
#[tokio::test]
async fn consoles_end_as_in_the_reference() {
    let golden = golden("guiroutes");
    let rows = cases(&golden, "ends");
    assert_eq!(rows.len(), 8);
    for row in rows {
        let name = row["name"].as_str().unwrap();
        let there = |who: &str| {
            row["there"]
                .as_array()
                .unwrap()
                .iter()
                .any(|one| one == who)
        };
        let kit = kit();
        let registry = kit.hub.registry();
        kit.hub.get_or_create("w");
        let (mut worker, mut browser) = (None, None);
        if there("worker") {
            worker = Some(kit.worker("w").await.0);
        }
        if there("browser") {
            browser = Some(kit.browser("w", Role::Admin).await.0);
        }
        if there("lease") {
            let request = RestHijackRequest {
                owner: "a".to_owned(),
                lease_s: 60,
                hijack_id: "h".to_owned(),
                acquired_by: Some("u1".to_owned()),
            };
            assert!(kit.hub.try_acquire_rest_hijack("w", request).await.is_ok());
        }
        let closed = Arc::new(AtomicU32::new(0));
        let attach = |closed: &Arc<AtomicU32>| {
            let console = Arc::new(Console(Arc::clone(closed)));
            let end = registry.session_end("w");
            registry.attach_console("w", console, &end).unwrap()
        };
        assert!(attach(&closed).is_none());
        // Somebody at the VNC page.
        let page = registry.session_end("w");
        match row["event"].as_str().unwrap() {
            "session deleted" => registry.end_session("w"),
            "worker gone" => {
                let hub = &kit.hub;
                hub.deregister_worker("w", worker.as_ref().unwrap())
                    .await
                    .unwrap();
                hub.prune_if_idle("w");
            }
            "browser gone" => {
                let browser = browser.as_ref().unwrap();
                let gone = kit.hub.cleanup_browser_disconnect("w", browser, false);
                gone.await.unwrap();
            }
            "lease released" => {
                kit.hub.release_rest_hijack("w", "h").await.unwrap();
            }
            "attached again" => {
                let previous = attach(&Arc::default()).unwrap();
                previous.close().unwrap();
            }
            other => panic!("{other}"),
        }
        let is_open = closed.load(Ordering::SeqCst) == 0;
        assert_eq!(is_open, row["console_open"], "{name}");
        let attached = registry.graphical_session("w").is_some();
        assert_eq!(attached, row["attached_afterwards"], "{name}");
        assert_eq!(!page.has_ended(), row["page_open"], "{name}");
        // The next session under the id has an end of its own.
        assert!(!registry.session_end("w").has_ended(), "{name}");
    }
}
