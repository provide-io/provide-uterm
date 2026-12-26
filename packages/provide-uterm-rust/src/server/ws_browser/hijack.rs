// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Taking a session over from the dashboard, stepping it, giving it back.

use serde_json::{json, Map, Value};

use super::socket::{Browser, Gone};
use crate::hub::{HijackDenied, OwnedInputDenied, Role, TUNNEL_STEPPED};
use crate::server::log_warn;
use crate::server::state::AppState;

const NO_WORKER: &str = "No worker connected for this session.";
const TAKEN: &str = "Already hijacked by another client.";

/// Puts what happened to the lease on the worker's timeline.
pub(super) fn note(state: &AppState, worker_id: &str, event: &str, owner: &str) {
    let data = Map::from_iter([("owner".to_owned(), Value::from(owner))]);
    state.hub.append_event(worker_id, event, data);
}

/// A control frame to the worker in the dashboard's name.
pub(super) fn control(action: &str, ts: f64) -> Map<String, Value> {
    let frame = json!({
        "type": "control",
        "action": action,
        "owner": "dashboard",
        "lease_s": 0,
        "ts": ts,
    });
    frame.as_object().cloned().unwrap_or_default()
}

impl Browser {
    pub(super) async fn request_hijack(&mut self) -> Result<(), Gone> {
        let state = self.state.clone();
        let (hub, worker_id) = (&state.hub, self.worker_id.clone());
        hub.touch_activity(&worker_id);
        if self.role != Role::Admin {
            return self.tell("Hijack requires admin role.").await;
        }
        let taken = hub.acquire_ws_hijack_and_pause(&worker_id, self.conn());
        let refusal = match taken.await {
            Ok(()) => {
                self.owned = true;
                hub.broadcast_hijack_state(&worker_id).await;
                hub.metric("hijack_acquires_total", 1);
                hub.notify_hijack_changed(&worker_id, true, Some("dashboard"));
                note(&state, &worker_id, "hijack_acquired", "dashboard_ws");
                return Ok(());
            }
            Err(HijackDenied::OpenMode) => {
                return self.tell("Hijack not available in open input mode.").await;
            }
            Err(HijackDenied::NoWorker) => NO_WORKER,
            Err(HijackDenied::AlreadyHijacked) => {
                hub.metric("hijack_conflicts_total", 1);
                TAKEN
            }
            Err(HijackDenied::Cancelled | HijackDenied::InvalidHijackId) => TAKEN,
        };
        self.tell(refusal).await?;
        self.send_hijack_state().await
    }

    pub(super) async fn step(&self) -> Result<(), Gone> {
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        // Only the holder steps: in open mode others may type, but not this.
        if !hub.is_current_dashboard_owner(worker_id, self.conn()) {
            return Ok(());
        }
        let Some(generation) = hub.browser_input_fence(worker_id, self.conn()) else {
            return Ok(());
        };
        let step = control("step", hub.clock().wall());
        let sent = hub.send_browser_owned_input(worker_id, self.conn(), Some(generation), &step);
        match sent.await {
            Ok(()) => {
                hub.metric("hijack_steps_total", 1);
                note(&self.state, worker_id, "hijack_step", "dashboard_ws");
                Ok(())
            }
            // The lease ended just now, which the browser hears separately.
            Err(OwnedInputDenied::NotOwner) => Ok(()),
            Err(OwnedInputDenied::Unsupported) => self.tell(TUNNEL_STEPPED).await,
            Err(_) => self.tell(NO_WORKER).await,
        }
    }

    pub(super) async fn release_hijack(&mut self) -> Result<(), Gone> {
        let state = self.state.clone();
        let (hub, worker_id) = (&state.hub, self.worker_id.clone());
        hub.touch_activity(&worker_id);
        let release = match hub.release_ws_hijack(&worker_id, self.conn()).await {
            Ok(release) => release,
            Err(error) => {
                log_warn(&format!(
                    "hijack_release_failed worker_id={worker_id} error={error}"
                ));
                return Ok(());
            }
        };
        if !release.released {
            return Ok(());
        }
        self.owned = false;
        hub.broadcast_hijack_state(&worker_id).await;
        if release.needs_resume {
            hub.notify_hijack_changed(&worker_id, false, None);
        }
        hub.metric("hijack_releases_total", 1);
        note(&state, &worker_id, "hijack_released", "dashboard_ws");
        Ok(())
    }
}
