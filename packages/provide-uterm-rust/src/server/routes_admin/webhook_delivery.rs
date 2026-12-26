// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Delivering events to one webhook (Go `server_webhooks.go`, Python
//! `webhooks.py`).

use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue};
use serde_json::{json, Value};

use super::webhook_guard::{is_loopback, WebhookGuard};
use super::webhook_registry::ShareCheck;
use crate::hub::{Event, EventReader, MetricFn, SharedClock};
use crate::pycompat::{dumps, float_repr, DumpsOptions};
use crate::serverauth::{build_webhook_signature, post_along, Route, Trace};
use crate::serverconfig::Secret;

/// How long to wait after each failed attempt, in seconds. One more attempt
/// follows the last.
const RETRY_DELAYS_S: [f64; 3] = [0.5, 1.0, 2.0];
/// How long one attempt may take, and finding the addresses before it.
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
/// How many refused deliveries in a row end a webhook: its destination will
/// not become allowed again.
const MAX_BLOCKED: u32 = 3;

const SIGNATURE_HEADER: &str = "x-uterm-signature";
const TIMESTAMP_HEADER: &str = "x-uterm-timestamp";

/// What every delivery needs.
pub(super) struct Courier {
    pub(super) guard: WebhookGuard,
    pub(super) share_live: Option<ShareCheck>,
    pub(super) on_metric: Option<MetricFn>,
    pub(super) clock: SharedClock,
}

/// Where one webhook's events go.
pub(super) struct Address {
    pub(super) webhook_id: String,
    pub(super) session_id: String,
    pub(super) url: String,
    pub(super) secret: Option<Secret>,
}

/// Why a delivery loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    /// There will be no more events: the server is stopping.
    Over,
    /// The destination was refused too often.
    Blocked,
}

/// What came of one event.
pub(super) enum Outcome {
    /// Sent, or given up on, or held back while the session is shared.
    Done,
    /// The destination may not be used.
    Refused,
}

impl Courier {
    fn metric(&self, name: &str) {
        if let Some(on_metric) = &self.on_metric {
            on_metric(name, 1);
        }
    }

    /// Delivers events in order until there will be no more. What arrives
    /// meanwhile waits in the subscription, which is bounded.
    pub(super) async fn run(&self, address: &Address, events: &EventReader) -> Ended {
        let mut blocked = 0;
        loop {
            let Some(event) = events.recv().await else {
                return Ended::Over;
            };
            let event = match events.show(event).await {
                Ok(Some(event)) => event,
                Ok(None) => continue,
                Err(error) => {
                    // What must be hidden is not known, so nothing is sent.
                    super::webhook_registry::log().warn(&format!(
                        "webhook_output_policy_failed webhook_id={} error={error}",
                        address.webhook_id
                    ));
                    continue;
                }
            };
            blocked = match self.deliver(address, event).await {
                Outcome::Done => 0,
                Outcome::Refused => blocked + 1,
            };
            if blocked >= MAX_BLOCKED {
                self.metric("webhook_auto_unregistered_total");
                super::webhook_registry::log().error(&format!(
                    "webhook_auto_unregistered webhook_id={} reason=ssrf_guard_threshold count={blocked}",
                    address.webhook_id
                ));
                return Ended::Blocked;
            }
        }
    }

    /// A destination on loopback was allowed because only local callers reach
    /// this server. A live share makes that untrue for the session, so nothing
    /// is sent there until it ends. That is no fault of the destination, and
    /// does not count against it. What goes through a proxy never arrives here.
    fn held_back(&self, address: &Address, destination: &Route) -> bool {
        let shared = self.share_live.as_ref();
        let way = &destination.way;
        let is_here = way.proxy.is_none() && way.addresses.iter().copied().any(is_loopback);
        let held = is_here && shared.is_some_and(|live| live(&address.session_id));
        if held {
            self.metric("webhook_delivery_blocked_tunnel_total");
            super::webhook_registry::log().warn(&format!(
                "webhook_delivery_blocked webhook_id={} reason=loopback_destination_while_tunnel_shared",
                address.webhook_id
            ));
        }
        held
    }

    pub(super) async fn deliver(&self, address: &Address, event: Event) -> Outcome {
        let id = &address.webhook_id;
        // Checked again for every event: a name can resolve to something else
        // than when it was registered.
        let destination = match self.guard.route(&address.url, ATTEMPT_TIMEOUT).await {
            Ok(destination) => destination,
            Err(refused) => {
                self.metric("webhook_delivery_blocked_total");
                super::webhook_registry::log().warn(&format!(
                    "webhook_delivery_blocked webhook_id={id} reason=unsafe_destination error={refused}"
                ));
                return Outcome::Refused;
            }
        };
        let now = self.clock.wall();
        let payload = json!({
            "webhook_id": id,
            "session_id": address.session_id,
            "event": Value::Object(event),
            "timestamp": now,
        });
        let body = dumps(&payload, &DumpsOptions::PYTHON_DEFAULT);
        let Some(headers) = headers(address.secret.as_ref(), body.as_bytes(), now) else {
            super::webhook_registry::log().error(&format!(
                "webhook_delivery_error webhook_id={id} error=the clock gives no usable time"
            ));
            return Outcome::Done;
        };
        let mut delays = RETRY_DELAYS_S.iter();
        for attempt in 1.. {
            // A share may have begun while this was waiting to try again.
            if self.held_back(address, &destination) {
                return Outcome::Done;
            }
            let body = body.clone().into_bytes();
            match post_along(&destination, ATTEMPT_TIMEOUT, headers.clone(), body).await {
                Ok(status) if (200..300).contains(&status) => return Outcome::Done,
                Ok(status) => {
                    self.metric("webhook_delivery_failed_total");
                    super::webhook_registry::log().warn(&format!(
                        "webhook_delivery_failed webhook_id={id} status={status} attempt={attempt}"
                    ));
                }
                Err(error) => super::webhook_registry::log().warn(&format!(
                    "webhook_delivery_error webhook_id={id} error={error} attempt={attempt}"
                )),
            }
            let Some(delay) = delays.next() else { break };
            self.clock.sleep(*delay).await;
        }
        self.metric("webhook_delivery_giving_up_total");
        super::webhook_registry::log()
            .error(&format!("webhook_delivery_giving_up webhook_id={id}"));
        Outcome::Done
    }
}

/// The headers of a delivery, signed when there is a secret and part of the
/// trace the webhook was registered in; `None` when the time is not a number a receiver could check.
fn headers(secret: Option<&Secret>, body: &[u8], now: f64) -> Option<HeaderMap> {
    let mut headers = HeaderMap::new();
    if !now.is_finite() {
        return None;
    }
    if let Some(secret) = secret {
        let timestamp = float_repr(now);
        let signature = build_webhook_signature(secret.expose(), body, &timestamp);
        headers.insert(TIMESTAMP_HEADER, HeaderValue::from_str(&timestamp).ok()?);
        headers.insert(SIGNATURE_HEADER, HeaderValue::from_str(&signature).ok()?);
    }
    Trace::current().add_to(&mut headers);
    Some(headers)
}

/// Shared between a registry and its loops.
pub(super) type SharedCourier = Arc<Courier>;

#[cfg(test)]
mod tests {
    use super::{headers, Secret, SIGNATURE_HEADER, TIMESTAMP_HEADER};

    /// A receiver could not check the age of such a signature.
    #[test]
    fn nothing_is_sent_at_a_time_that_is_no_number() {
        let secret = Secret::new("s");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(headers(Some(&secret), b"{}", bad).is_none());
            assert!(headers(None, b"{}", bad).is_none());
        }
        let signed = headers(Some(&secret), b"{}", 1_700_000_000.123_456).unwrap();
        assert_eq!(signed[TIMESTAMP_HEADER], "1700000000.123456");
        assert!(signed.contains_key(SIGNATURE_HEADER));
    }
}
