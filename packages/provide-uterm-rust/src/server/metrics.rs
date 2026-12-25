// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server's counters.

use std::sync::{Mutex, PoisonError};

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::hub::MetricFn;

/// The counters that exist from the start, so a scrape before the first event
/// sees them at zero. In the reference's order.
pub const INITIAL_METRICS: [&str; 26] = [
    "http_requests_total",
    "http_requests_4xx_total",
    "http_requests_5xx_total",
    "http_requests_error_total",
    "auth_failures_http_total",
    "auth_failures_ws_total",
    "ws_disconnect_total",
    "ws_disconnect_worker_total",
    "ws_disconnect_browser_total",
    "hijack_conflicts_total",
    "hijack_lease_expiries_total",
    "hijack_acquires_total",
    "hijack_releases_total",
    "hijack_steps_total",
    "ws_browser_rate_limited_total",
    "ws_browser_control_rate_limited_total",
    "ws_worker_frame_invalid_total",
    "rest_acquire_rate_limited_total",
    "rest_send_rate_limited_total",
    "rest_step_rate_limited_total",
    "webhook_delivery_blocked_total",
    "webhook_delivery_blocked_tunnel_total",
    "webhook_auto_unregistered_total",
    "webhook_delivery_failed_total",
    "webhook_delivery_giving_up_total",
    "event_bus_subscriber_drop_total",
];

/// Most counters kept. Names come from the code, never from a request; the cap
/// only keeps a mistake there from growing without end.
const MAX_METRICS: usize = 512;

/// Counters by name.
#[derive(Debug)]
pub struct Metrics(Mutex<IndexMap<String, u64>>);

impl Default for Metrics {
    fn default() -> Self {
        let initial = INITIAL_METRICS.map(|name| (name.to_owned(), 0));
        Self(Mutex::new(initial.into_iter().collect()))
    }
}

impl Metrics {
    /// The [`INITIAL_METRICS`], all zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `by` to a counter, which starts at zero.
    pub fn inc(&self, name: &str, by: u64) {
        let mut counters = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = counters.get_mut(name) {
            *value = value.saturating_add(by);
        } else if counters.len() < MAX_METRICS {
            counters.insert(name.to_owned(), by);
        }
    }

    /// A counter's value; zero for one nobody has touched.
    #[must_use]
    pub fn get(&self, name: &str) -> u64 {
        let counters = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        counters.get(name).copied().unwrap_or(0)
    }

    /// Every counter, in the order it first appeared.
    #[must_use]
    pub fn snapshot(&self) -> Map<String, Value> {
        let counters = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        counters
            .iter()
            .map(|(name, value)| (name.clone(), Value::from(*value)))
            .collect()
    }

    /// The Prometheus text format, sorted by name.
    #[must_use]
    pub fn prometheus(&self) -> String {
        let counters = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut lines: Vec<String> = counters
            .iter()
            .map(|(name, value)| format!("# TYPE {name} counter\n{name} {value}\n"))
            .collect();
        lines.sort_unstable();
        lines.concat()
    }

    /// The hook the hub, the event bus and the webhooks report through.
    #[must_use]
    pub fn hook(self: &std::sync::Arc<Self>) -> MetricFn {
        let metrics = std::sync::Arc::clone(self);
        std::sync::Arc::new(move |name, by| metrics.inc(name, by))
    }
}
