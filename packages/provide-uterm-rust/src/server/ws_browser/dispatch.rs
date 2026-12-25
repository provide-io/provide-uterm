// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a browser's frames do.

use std::sync::Arc;

use serde_json::Value;

use super::socket::{Browser, Gone};
use crate::controlchannel::Chunk;
use crate::frames::{make_heartbeat_ack_frame, make_pong_frame};
use crate::hub::{Event, RateError, TermHub, TokenBucket};
use crate::pycompat::str_value;
use crate::server::log_warn;
use crate::server::ws_worker::is_finite;

/// How much a connection may send: typing and everything else apart, so that
/// neither starves the other.
pub(super) struct Limits {
    input: TokenBucket,
    control: TokenBucket,
}

impl Limits {
    pub(super) fn new(hub: &TermHub) -> Result<Self, RateError> {
        let bucket = |rate| TokenBucket::new(rate, None, Arc::clone(hub.clock()));
        Ok(Self {
            input: bucket(hub.browser_rate_limit_per_sec())?,
            control: bucket(hub.browser_control_rate_limit_per_sec())?,
        })
    }
}

impl Browser {
    /// Deals with one frame. A frame that makes no sense does nothing.
    pub(super) async fn dispatch(&mut self, chunk: Chunk, limits: &mut Limits) -> Result<(), Gone> {
        let frame = match chunk {
            Chunk::Data(data) => return self.input(&data, limits).await,
            Chunk::Control(frame) => frame,
        };
        let kind = frame
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind == "input" {
            let data = frame.get("data").map_or_else(String::new, str_value);
            return self.input(&data, limits).await;
        }
        if !limits.control.allow() {
            let hub = &self.state.hub;
            hub.metric("ws_browser_control_rate_limited_total", 1);
            log_warn(&format!(
                "ws_browser_control_rate_limited worker_id={}",
                self.worker_id
            ));
            return self.tell("rate_limited").await;
        }
        // Presence and HTTP control are passed on, where others must read them.
        if !frame.values().all(is_finite) {
            log_warn(&format!(
                "ws_browser_frame_invalid worker_id={} type={kind:?}",
                self.worker_id
            ));
            return Ok(());
        }
        match kind {
            "resume" => self.resume(&frame).await,
            "presence_update" | "queued_input" | "control_request" => {
                self.presence(&frame);
                Ok(())
            }
            "fanout_send" => self.fan_out(&frame).await,
            "snapshot_req" => {
                self.request_snapshot().await;
                Ok(())
            }
            "analyze_req" => {
                let hub = &self.state.hub;
                if hub.touch_if_owner(&self.worker_id, self.conn()).is_some() {
                    hub.request_analysis(&self.worker_id).await;
                }
                Ok(())
            }
            "heartbeat" => self.heartbeat().await,
            "hijack_request" => self.request_hijack().await,
            "hijack_step" => self.step().await,
            "hijack_release" => self.release_hijack().await,
            "ping" => {
                let now = self.state.hub.clock().wall();
                self.send_frame(&make_pong_frame(Some(now))).await
            }
            "http_action" | "http_intercept_toggle" | "http_inspect_toggle" => {
                self.forward(&frame).await;
                Ok(())
            }
            _ => Ok(()),
        }
    }
    async fn input(&self, data: &str, limits: &mut Limits) -> Result<(), Gone> {
        let hub = &self.state.hub;
        if !limits.input.allow() {
            hub.metric("ws_browser_rate_limited_total", 1);
            log_warn(&format!(
                "ws_browser_rate_limited worker_id={}",
                self.worker_id
            ));
            return self.tell("rate_limited").await;
        }
        hub.touch_activity(&self.worker_id);
        // Who may type is the hub's to say, and it tells the browser itself.
        let submitted = hub.submit_browser_input(&self.worker_id, self.conn(), data);
        if let Err(error) = submitted.await {
            log_warn(&format!(
                "browser_input_dropped worker_id={} error={error}",
                self.worker_id
            ));
        }
        Ok(())
    }

    /// Asks the worker for a fresh screen. While somebody holds the session
    /// only they may: a stray screen would confuse their prompt detection.
    async fn request_snapshot(&self) {
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        if hub.touch_if_owner(worker_id, self.conn()).is_some()
            || !hub.check_still_hijacked(worker_id)
        {
            hub.request_snapshot(worker_id).await;
        }
    }

    async fn heartbeat(&self) -> Result<(), Gone> {
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        let Some(expires_at) = hub.touch_if_owner(worker_id, self.conn()) else {
            return Ok(());
        };
        let expires_at = hub.mono_to_wall(expires_at);
        let ack = make_heartbeat_ack_frame(expires_at, Some(hub.clock().wall()));
        self.send_frame(&ack).await?;
        hub.broadcast_hijack_state(worker_id).await;
        Ok(())
    }

    /// Passes HTTP inspection control on, if the browser may type.
    async fn forward(&self, frame: &Event) {
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        let Some(generation) = hub.browser_input_fence(worker_id, self.conn()) else {
            return;
        };
        let sent = hub.send_browser_owned_input(worker_id, self.conn(), Some(generation), frame);
        if let Err(error) = sent.await {
            log_warn(&format!(
                "http_control_not_forwarded worker_id={worker_id} error={error}"
            ));
        }
    }
}
