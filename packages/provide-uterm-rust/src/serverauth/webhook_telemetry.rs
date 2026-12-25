// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tells an external service what happens to sessions. Reference
//! `WebhookTelemetrySink` in `provide.uterm.server.bridge.hub.ext`.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::HeaderMap;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::egress::{assert_webhook_target_allowed, Resolver};
use super::outbound::{signed_headers, timeout_from, HttpClient, WebhookError};
use crate::hub::{PolicyGateError, Role, SharedClock, TelemetryEvent, TelemetrySink};
use crate::pycompat::{dumps, DumpsOptions};
use crate::serverconfig::Secret;

/// Most events waiting to be delivered; further ones are lost.
const MAX_QUEUED: usize = 1024;
/// The largest event delivered, in bytes.
const MAX_EVENT_BYTES: usize = 64 * 1024;

enum Item {
    Event(HeaderMap, Vec<u8>),
    /// Everything before it has been dealt with once this is dropped.
    Mark(#[allow(dead_code, reason = "held for its Drop")] oneshot::Sender<()>),
}

struct Service {
    url: String,
    http: HttpClient,
    resolver: Arc<dyn Resolver>,
}

impl Service {
    async fn deliver(&self, headers: HeaderMap, body: Vec<u8>) -> Result<(), WebhookError> {
        assert_webhook_target_allowed(&self.url, self.resolver.as_ref()).await?;
        self.http.post(&self.url, headers, body).await.map(drop)
    }

    /// Delivers one event after the other, in the order they happened.
    async fn run(self: Arc<Self>, mut items: mpsc::Receiver<Item>) {
        while let Some(item) = items.recv().await {
            let Item::Event(headers, body) = item else {
                continue;
            };
            if let Err(error) = self.deliver(headers, body).await {
                super::debug(&format!("telemetry_webhook_failed error={error}"));
            }
        }
    }
}

/// Posts each event, signed, to a webhook.
///
/// Reporting an event only queues it, so a service that is slow or gone holds
/// nothing up: what it does not take is lost.
pub struct WebhookTelemetrySink {
    service: Arc<Service>,
    secret: Option<Secret>,
    clock: SharedClock,
    queue: OnceLock<mpsc::Sender<Item>>,
    is_behind: AtomicBool,
}

impl fmt::Debug for WebhookTelemetrySink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookTelemetrySink")
            .finish_non_exhaustive()
    }
}

impl WebhookTelemetrySink {
    /// A sink whose service has `timeout_s` to take an event. `resolver` finds
    /// its address, and is asked again for each connection.
    #[must_use]
    pub fn new(
        url: impl Into<String>,
        secret: Option<Secret>,
        timeout_s: f64,
        resolver: Arc<dyn Resolver>,
        clock: SharedClock,
    ) -> Self {
        let http = HttpClient::new(timeout_from(timeout_s), Some(Arc::clone(&resolver)));
        Self {
            service: Arc::new(Service {
                url: url.into(),
                http,
                resolver,
            }),
            secret,
            clock,
            queue: OnceLock::new(),
            is_behind: AtomicBool::new(false),
        }
    }

    /// Where events go. The first one starts the delivery, which ends with the
    /// sink.
    fn queue(&self) -> &mpsc::Sender<Item> {
        self.queue.get_or_init(|| {
            let (queue, items) = mpsc::channel(MAX_QUEUED);
            tokio::spawn(Arc::clone(&self.service).run(items));
            queue
        })
    }

    /// Waits, for at most `limit`, until what was reported so far is delivered
    /// or lost.
    pub async fn drain(&self, limit: Duration) {
        let Some(queue) = self.queue.get() else {
            return;
        };
        let delivered = async {
            let (mark, reached) = oneshot::channel();
            if queue.send(Item::Mark(mark)).await.is_ok() {
                let _ = reached.await;
            }
        };
        if tokio::time::timeout(limit, delivered).await.is_err() {
            super::warn("telemetry_webhook_drain_timed_out");
        }
    }
}

#[async_trait]
impl TelemetrySink for WebhookTelemetrySink {
    async fn emit(&self, event: TelemetryEvent) -> Result<(), PolicyGateError> {
        let event = json!({
            "event_type": event.event_type,
            "worker_id": event.worker_id,
            "principal": event.principal,
            "role": event.role.map(Role::as_str),
            "metadata": event.metadata,
            "timestamp": event.timestamp,
        });
        let body = dumps(&event, &DumpsOptions::COMPACT).into_bytes();
        if body.len() > MAX_EVENT_BYTES {
            super::warn("telemetry_event_dropped reason=too_large");
            return Ok(());
        }
        // Made here: the trace is that of whatever caused the event.
        let headers = match signed_headers(self.secret.as_ref(), &body, &self.clock) {
            Ok(headers) => headers,
            Err(error) => {
                super::debug(&format!("telemetry_webhook_failed error={error}"));
                return Ok(());
            }
        };
        let is_behind = self.queue().try_send(Item::Event(headers, body)).is_err();
        // Said once each time it falls behind, not for every event.
        if is_behind && !self.is_behind.swap(true, Ordering::Relaxed) {
            super::warn("telemetry_events_dropped reason=webhook_is_behind");
        } else if !is_behind {
            self.is_behind.store(false, Ordering::Relaxed);
        }
        Ok(())
    }
}
