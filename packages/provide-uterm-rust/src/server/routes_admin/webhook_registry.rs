// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The session webhooks of a server (Go `server_webhooks.go`, Python
//! `webhooks.WebhookManager`).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use provide_telemetry::Logger;
use serde_json::{json, Map, Value};
use tokio::sync::oneshot;

use super::webhook_delivery::{Address, Courier, Ended, SharedCourier};
use super::webhook_guard::WebhookGuard;
use crate::hub::{
    new_real_clock, EventBusError, EventReader, MetricFn, SharedClock, TermHub, Until, WatchError,
    DEFAULT_MAX_PATTERN_LENGTH,
};
use crate::patterns::{compile, Flags};
use crate::pycompat::display_url;
use crate::server::{ServerCore, WebhookManager, WebhookRejected, WebhookRequest};
use crate::serverauth::{Egress, SystemResolver, Trace};
use crate::serverconfig::{is_loopback_host, UtermServerConfig};
use crate::tunnel;

/// Most webhooks a session may have.
const MAX_WEBHOOKS_PER_SESSION: usize = 100;

/// How long finding the addresses of a new webhook may take, while the caller
/// waits.
const REGISTER_RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);

/// The logger of webhooks. It is never told a URL or a secret: a URL can hold
/// a credential.
pub(super) fn log() -> Logger {
    provide_telemetry::get_logger(Some("uterm.server.webhooks"))
}

/// Whether a session can be watched from elsewhere through a live share.
pub type ShareCheck = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What a [`WebhookRegistry`] works with.
#[derive(Clone)]
pub struct WebhookOptions {
    /// Let deliveries go to loopback addresses.
    pub allow_loopback: bool,
    /// Whether a session is shared, when loopback is closed to it.
    pub share_live: Option<ShareCheck>,
    /// Where deliveries are counted.
    pub on_metric: Option<MetricFn>,
    /// The way deliveries leave.
    pub egress: Egress,
    /// Times signatures and retries.
    pub clock: SharedClock,
}

impl Default for WebhookOptions {
    /// The closed posture: no loopback.
    fn default() -> Self {
        Self {
            allow_loopback: false,
            share_live: None,
            on_metric: None,
            egress: Egress::direct(Arc::new(SystemResolver)),
            clock: new_real_clock(),
        }
    }
}

impl std::fmt::Debug for WebhookOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookOptions")
            .field("allow_loopback", &self.allow_loopback)
            .finish_non_exhaustive()
    }
}

impl WebhookOptions {
    /// What a server with this configuration uses.
    ///
    /// Loopback is open when the configuration says so, and when the server
    /// listens on loopback only: nobody else can then ask it to deliver there.
    /// A share changes that, which `tunnels` tells at every delivery.
    #[must_use]
    pub fn for_server(
        config: &UtermServerConfig,
        core: &ServerCore,
        tunnels: Arc<dyn tunnel::Store>,
    ) -> Self {
        let clock = Arc::clone(&core.clock);
        let share_live = move |session_id: &str| {
            let share = tunnels.get_token(session_id);
            // One that ends now has ended. One without a usable end has not.
            share.is_some_and(|share| share.expires_at.is_nan() || clock.wall() < share.expires_at)
        };
        Self {
            allow_loopback: config.webhooks.allow_loopback_destinations
                || is_loopback_host(&config.server.host),
            share_live: Some(Arc::new(share_live)),
            on_metric: Some(core.metrics.hook()),
            egress: Egress::new(
                Arc::new(SystemResolver),
                config.security.egress_proxy_url.clone(),
            ),
            clock: Arc::clone(&core.clock),
        }
    }
}

struct Entry {
    session_id: String,
    document: Map<String, Value>,
    /// Dropping this ends the delivery loop, whatever it is doing.
    running: oneshot::Sender<()>,
    /// Resolves when the loop has ended.
    ended: oneshot::Receiver<()>,
}

type Entries = Mutex<IndexMap<String, Entry>>;

fn lock(entries: &Entries) -> MutexGuard<'_, IndexMap<String, Entry>> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The webhooks of a server's sessions, in memory, each with a loop that
/// delivers what the hub's event bus reports.
///
/// The loops belong to the hub's background tasks, so they end with the
/// server, and with the registry. A session's webhooks go on with whichever
/// worker comes next, until they are unregistered or the session is deleted.
pub struct WebhookRegistry {
    hub: TermHub,
    courier: SharedCourier,
    entries: Arc<Entries>,
}

impl std::fmt::Debug for WebhookRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookRegistry")
            .field("webhooks", &lock(&self.entries).len())
            .finish_non_exhaustive()
    }
}

impl WebhookRegistry {
    /// An empty registry for the sessions of `hub`.
    #[must_use]
    pub fn new(hub: TermHub, options: WebhookOptions) -> Self {
        Self {
            hub,
            courier: Arc::new(Courier {
                guard: WebhookGuard {
                    egress: options.egress,
                    allow_loopback: options.allow_loopback,
                },
                share_live: options.share_live,
                on_metric: options.on_metric,
                clock: options.clock,
            }),
            entries: Arc::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn courier(&self) -> &Courier {
        &self.courier
    }

    /// Ends every delivery and forgets every webhook. Nothing is sent once
    /// this returns.
    pub async fn shutdown(&self) {
        let entries = std::mem::take(&mut *lock(&self.entries));
        for (_, entry) in entries {
            end(entry).await;
        }
    }

    /// Subscribes to a session's events; `None` when the hub has no bus, which
    /// leaves the webhook inert.
    async fn subscribe(
        &self,
        request: &WebhookRequest,
    ) -> Result<Option<EventReader>, WebhookRejected> {
        let Some(bus) = self.hub.event_bus() else {
            return Ok(None);
        };
        let types: Vec<&str> = request.event_types.iter().map(String::as_str).collect();
        let types = (!types.is_empty()).then_some(types.as_slice());
        let (pattern, reader) = (request.pattern.as_deref(), request.reader.as_ref());
        let events = self.hub.read_events(
            bus,
            &request.session_id,
            types,
            pattern,
            reader,
            Until::Removed,
        );
        events.await.map(Some).map_err(|error| match error {
            WatchError::Bus(EventBusError::TooManySubscribers { .. }) => {
                WebhookRejected::TooManyWatchers
            }
            WatchError::Bus(error @ EventBusError::Pattern(_)) => {
                WebhookRejected::Invalid(error.to_string())
            }
            WatchError::Policy(error) => error.into(),
        })
    }
}

/// Ends a webhook's loop and waits until it has.
async fn end(entry: Entry) {
    let Entry { running, ended, .. } = entry;
    drop(running);
    let _ = ended.await;
}

/// Runs a webhook until it is unregistered or its events end.
async fn run(
    courier: SharedCourier,
    address: Address,
    events: EventReader,
    unregistered: oneshot::Receiver<()>,
    entries: Weak<Entries>,
) {
    let ended = tokio::select! {
        _ = unregistered => return,
        ended = courier.run(&address, &events) => ended,
    };
    if ended == Ended::Blocked {
        if let Some(entries) = entries.upgrade() {
            lock(&entries).shift_remove(&address.webhook_id);
        }
    }
}

#[async_trait]
impl WebhookManager for WebhookRegistry {
    async fn validate_url(&self, url: &str) -> Result<(), WebhookRejected> {
        let guard = &self.courier.guard;
        let checked = guard.check(url, REGISTER_RESOLVE_TIMEOUT).await;
        checked.map_err(|refused| WebhookRejected::Invalid(refused.to_string()))
    }

    fn validate_pattern(&self, pattern: &str) -> Result<(), WebhookRejected> {
        compile(pattern, DEFAULT_MAX_PATTERN_LENGTH, Flags::NONE)
            .map(drop)
            .map_err(|error| WebhookRejected::Invalid(format!("invalid pattern: {error}")))
    }

    async fn register(
        &self,
        request: WebhookRequest,
    ) -> Result<Map<String, Value>, WebhookRejected> {
        self.validate_url(&request.url).await?;
        if let Some(pattern) = &request.pattern {
            self.validate_pattern(pattern)?;
        }
        // Subscribed before the caller is told, so that it misses nothing.
        let events = self.subscribe(&request).await?;
        let webhook_id = uuid::Uuid::new_v4().simple().to_string();
        let types = &request.event_types;
        let document = json!({
            "webhook_id": webhook_id,
            "session_id": request.session_id,
            "url": display_url(&request.url),
            "event_types": (!types.is_empty()).then_some(types),
            "pattern": request.pattern,
        });
        let Value::Object(document) = document else {
            return Err(WebhookRejected::Invalid(
                "webhook could not be stored".to_owned(),
            ));
        };
        let (running, unregistered) = oneshot::channel();
        let (alive, ended) = oneshot::channel::<()>();
        {
            let mut entries = lock(&self.entries);
            let held = entries
                .values()
                .filter(|entry| entry.session_id == request.session_id);
            if held.count() >= MAX_WEBHOOKS_PER_SESSION {
                return Err(WebhookRejected::Invalid(format!(
                    "a session may have at most {MAX_WEBHOOKS_PER_SESSION} webhooks"
                )));
            }
            entries.insert(
                webhook_id.clone(),
                Entry {
                    session_id: request.session_id.clone(),
                    document: document.clone(),
                    running,
                    ended,
                },
            );
        }
        if let Some(events) = events {
            let address = Address {
                webhook_id,
                session_id: request.session_id,
                url: request.url,
                secret: request.secret.filter(|secret| !secret.expose().is_empty()),
            };
            let courier = Arc::clone(&self.courier);
            let entries = Arc::downgrade(&self.entries);
            let trace = Trace::current();
            self.hub.spawn_background(async move {
                let _entered = trace.enter();
                run(courier, address, events, unregistered, entries).await;
                drop(alive);
            });
        }
        Ok(document)
    }

    fn list(&self, session_id: &str) -> Vec<Map<String, Value>> {
        let entries = lock(&self.entries);
        let mine = entries
            .values()
            .filter(|entry| entry.session_id == session_id);
        mine.map(|entry| entry.document.clone()).collect()
    }

    fn get(&self, webhook_id: &str) -> Option<Map<String, Value>> {
        lock(&self.entries)
            .get(webhook_id)
            .map(|entry| entry.document.clone())
    }

    async fn unregister(&self, webhook_id: &str) -> bool {
        let entry = lock(&self.entries).shift_remove(webhook_id);
        match entry {
            Some(entry) => {
                end(entry).await;
                true
            }
            None => false,
        }
    }

    async fn forget_session(&self, session_id: &str) {
        let gone: Vec<Entry> = {
            let mut entries = lock(&self.entries);
            let all = std::mem::take(&mut *entries);
            let (gone, kept) = all
                .into_iter()
                .partition(|(_, entry)| entry.session_id == session_id);
            *entries = kept;
            let gone: IndexMap<String, Entry> = gone;
            gone.into_values().collect()
        };
        futures_util::future::join_all(gone.into_iter().map(end)).await;
    }
}
