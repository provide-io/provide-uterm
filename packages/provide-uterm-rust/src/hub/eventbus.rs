// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Real-time event fan-out (Go `hub/eventbus.go`, Python
//! `bridge/hub/event_bus.py`).
//!
//! Every subscription queue is bounded both in events and in serialized JSON
//! bytes; when full, the oldest event is dropped.

use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use provide_telemetry::get_logger;
use regex::Regex;
use serde_json::{Map, Value};
use tokio::sync::Notify;

use crate::patterns::{compile, Flags, PatternError, MAX_SEARCHED_CHARS};

#[path = "eventbus_item.rs"]
mod item;
pub(super) use item::{py_str, py_text};

/// Default events buffered per subscriber.
pub const DEFAULT_MAX_QUEUE_DEPTH: usize = 500;
/// Default subscriptions allowed per worker.
pub const DEFAULT_MAX_SUBSCRIBERS_PER_WORKER: usize = 100;
/// Default serialized bytes buffered per subscriber.
pub const DEFAULT_MAX_QUEUE_BYTES: usize = 1024 * 1024;
/// Default longest watch pattern, in characters.
pub const DEFAULT_MAX_PATTERN_LENGTH: usize = 256;
/// Default number of screen characters a watch pattern is matched against.
pub const DEFAULT_MAX_MATCH_INPUT_CHARS: usize = MAX_SEARCHED_CHARS;
const DROP_METRIC: &str = "event_bus_subscriber_drop_total";

/// An event: a JSON object.
pub type Event = Map<String, Value>;
/// One item taken from a subscription queue (Go's event or nil sentinel).
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    /// A delivered event, with `worker_id` added.
    Event(Event),
    /// The worker disconnected, or the bus closed: end of stream.
    Closed,
}

/// Metric sink, called with a counter name and an increment.
pub type MetricFn = Arc<dyn Fn(&str, u64) + Send + Sync>;
/// Test seam answering [`Subscription::pending`] for the workers it knows.
pub type PendingOverrideFn = Arc<dyn Fn(&str) -> Option<usize> + Send + Sync>;

/// Why a subscription was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EventBusError {
    /// The worker already has the maximum number of subscribers.
    #[error("EventBus: max subscribers ({max}) reached for worker {}", crate::pycompat::str_repr(.worker_id))]
    TooManySubscribers {
        /// Configured maximum.
        max: usize,
        /// Worker asked for.
        worker_id: String,
    },
    /// The watch pattern was refused.
    #[error("invalid pattern: {0}")]
    Pattern(#[from] PatternError),
}

/// Configuration for an [`EventBus`]. A zero selects the default.
#[derive(Clone, Default)]
pub struct EventBusOptions {
    /// Events buffered per subscriber (500).
    pub max_queue_depth: usize,
    /// Subscriptions per worker (100).
    pub max_subscribers_per_worker: usize,
    /// Longest watch pattern in characters (512).
    pub max_pattern_length: usize,
    /// Screen characters matched against a pattern (8192).
    pub max_match_input_chars: usize,
    /// Serialized bytes buffered per subscriber (1 MiB).
    pub max_queue_bytes: usize,
    /// Receives drop counts.
    pub on_metric: Option<MetricFn>,
    /// Overrides [`Subscription::pending`]; `None` in production.
    pub pending_override: Option<PendingOverrideFn>,
}

#[derive(Default)]
struct Queue {
    /// `(event, serialized size)`; a `None` event is the disconnect sentinel.
    items: VecDeque<(Option<Event>, usize)>,
    bytes: usize,
    dropped: u64,
    /// Set once the sentinel is queued; nothing is accepted after it.
    closed: bool,
}

impl Queue {
    fn pop(&mut self) -> Option<Delivery> {
        let (event, size) = self.items.pop_front()?;
        self.bytes = self.bytes.saturating_sub(size);
        Some(event.map_or(Delivery::Closed, Delivery::Event))
    }
}

/// A pattern that a screen is searched for.
pub(super) struct ScreenPattern {
    regex: Regex,
    max_chars: usize,
}

impl ScreenPattern {
    /// Whether it occurs in the screen that the event carries. An event without
    /// one has an empty screen.
    pub(super) fn matches(&self, event: &Event) -> bool {
        let screen = item::screen_text(event, self.max_chars);
        self.regex.is_match(&screen)
    }
}

/// How long a watcher is told of events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    /// Until the worker that is there, or comes first, goes.
    WorkerGone,
    /// Whichever workers come and go, for as long as it wants.
    Removed,
}

struct Sub {
    id: u64,
    worker_id: String,
    event_types: Option<Vec<String>>,
    pattern: Option<ScreenPattern>,
    until: Until,
    queue: Mutex<Queue>,
    ready: Notify,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Inner {
    max_queue_depth: usize,
    max_subscribers_per_worker: usize,
    max_pattern_length: usize,
    max_match_input_chars: usize,
    max_queue_bytes: usize,
    on_metric: Option<MetricFn>,
    pending_override: Option<PendingOverrideFn>,
    registry: Mutex<Registry>,
    next_id: AtomicU64,
}

#[derive(Default)]
struct Registry {
    closed: bool,
    subs: HashMap<String, Vec<Arc<Sub>>>,
}

impl Inner {
    /// Reports drops, outside every lock. A panicking sink is contained.
    fn metric(&self, drops: u64) {
        let Some(sink) = &self.on_metric else { return };
        for _ in 0..drops {
            if catch_unwind(AssertUnwindSafe(|| sink(DROP_METRIC, 1))).is_err() {
                get_logger(Some("uterm.hub")).warn("event_bus_metric_error");
            }
        }
    }

    fn push_sentinel(&self, sub: &Sub) {
        let mut drops = 0;
        {
            let mut queue = lock(&sub.queue);
            if queue.closed {
                return;
            }
            while queue.items.len() >= self.max_queue_depth && queue.pop().is_some() {
                drops += 1;
            }
            queue.dropped = queue.dropped.saturating_add(drops);
            queue.items.push_back((None, 0));
            queue.closed = true;
        }
        sub.ready.notify_one();
        self.metric(drops);
    }

    fn remove(&self, sub: &Sub) {
        let mut registry = lock(&self.registry);
        if let Some(list) = registry.subs.get_mut(&sub.worker_id) {
            list.retain(|s| s.id != sub.id);
            if list.is_empty() {
                registry.subs.remove(&sub.worker_id);
            }
        }
    }
}

/// One active watcher. Unsubscribes when [`remove`](Self::remove)d or dropped;
/// events already queued stay readable.
pub struct Subscription {
    bus: Arc<Inner>,
    sub: Arc<Sub>,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("id", &self.sub.id)
            .field("worker_id", &self.sub.worker_id)
            .finish_non_exhaustive()
    }
}

impl Subscription {
    /// Identifier, unique within its bus (hexadecimal).
    #[must_use]
    pub fn id(&self) -> String {
        format!("{:x}", self.sub.id)
    }

    /// The watched worker.
    #[must_use]
    pub fn worker_id(&self) -> &str {
        &self.sub.worker_id
    }

    /// Events dropped for this subscription.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        lock(&self.sub.queue).dropped
    }

    /// Items queued and not yet consumed, sentinel included.
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.sub.queue).items.len()
    }

    /// Whether nothing is queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Serialized bytes currently queued.
    #[must_use]
    pub fn queued_bytes(&self) -> usize {
        lock(&self.sub.queue).bytes
    }

    /// [`len`](Self::len), unless the bus's `pending_override` answers.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.bus
            .pending_override
            .as_ref()
            .and_then(|f| f(&self.sub.worker_id))
            .unwrap_or_else(|| self.len())
    }

    /// Takes the next item without waiting; `None` when nothing is queued.
    #[must_use]
    pub fn try_recv(&self) -> Option<Delivery> {
        lock(&self.sub.queue).pop()
    }

    /// Waits for the next item. Like the reference queue it stays pending once
    /// [`Delivery::Closed`] has been consumed, so bound the wait with a timeout. Cancel-safe.
    pub async fn recv(&self) -> Delivery {
        loop {
            let ready = self.sub.ready.notified();
            tokio::pin!(ready);
            ready.as_mut().enable();
            if let Some(item) = self.try_recv() {
                if !self.is_empty() {
                    self.sub.ready.notify_one();
                }
                return item;
            }
            ready.await;
        }
    }

    /// Unsubscribes. Idempotent.
    pub fn remove(&self) {
        self.bus.remove(&self.sub);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Fans hub events out to per-worker subscribers. Cloning shares the bus.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus").finish_non_exhaustive()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(EventBusOptions::default())
    }
}

impl EventBus {
    /// Builds a bus.
    #[must_use]
    pub fn new(options: EventBusOptions) -> Self {
        let pick = |v: usize, default: usize| if v == 0 { default } else { v };
        Self {
            inner: Arc::new(Inner {
                max_queue_depth: pick(options.max_queue_depth, DEFAULT_MAX_QUEUE_DEPTH),
                max_subscribers_per_worker: pick(
                    options.max_subscribers_per_worker,
                    DEFAULT_MAX_SUBSCRIBERS_PER_WORKER,
                ),
                max_pattern_length: pick(options.max_pattern_length, DEFAULT_MAX_PATTERN_LENGTH),
                max_match_input_chars: pick(
                    options.max_match_input_chars,
                    DEFAULT_MAX_MATCH_INPUT_CHARS,
                ),
                max_queue_bytes: pick(options.max_queue_bytes, DEFAULT_MAX_QUEUE_BYTES),
                on_metric: options.on_metric,
                pending_override: options.pending_override,
                registry: Mutex::default(),
                next_id: AtomicU64::new(1),
            }),
        }
    }

    /// Delivers `event` to the subscribers of `worker_id` without blocking.
    pub fn enqueue(&self, worker_id: &str, event: &Event) {
        let targets = lock(&self.inner.registry)
            .subs
            .get(worker_id)
            .cloned()
            .unwrap_or_default();
        // One fitted copy per enqueue: the byte cap is the same for everyone.
        let mut fitted = None;
        for sub in targets {
            if let Some(types) = &sub.event_types {
                let kind = event.get("type").and_then(Value::as_str);
                if !kind.is_some_and(|k| types.iter().any(|t| t == k)) {
                    continue;
                }
            }
            if let Some(pattern) = &sub.pattern {
                if !pattern.matches(event) {
                    continue;
                }
            }
            let fitted = fitted
                .get_or_insert_with(|| item::fit(worker_id, event, self.inner.max_queue_bytes));
            self.deliver(&sub, fitted.as_ref());
        }
    }

    fn deliver(&self, sub: &Sub, fitted: Option<&(Event, usize)>) {
        let mut drops = 0;
        {
            let mut queue = lock(&sub.queue);
            if queue.closed {
                return;
            }
            match fitted {
                // Too big even after trimming: the event itself is the drop.
                None => drops = 1,
                Some((event, size)) => {
                    while (queue.items.len() >= self.inner.max_queue_depth
                        || queue.bytes.saturating_add(*size) > self.inner.max_queue_bytes)
                        && queue.pop().is_some()
                    {
                        drops += 1;
                    }
                    queue.bytes = queue.bytes.saturating_add(*size);
                    queue.items.push_back((Some(event.clone()), *size));
                }
            }
            queue.dropped = queue.dropped.saturating_add(drops);
        }
        sub.ready.notify_one();
        self.inner.metric(drops);
    }

    /// Sends the sentinel to the subscribers of `worker_id` and forgets them,
    /// but for those that stay for its next worker.
    pub fn close_worker(&self, worker_id: &str) {
        let leaving = {
            let subs = &mut lock(&self.inner.registry).subs;
            let all = subs.remove(worker_id).unwrap_or_default();
            let ends = |sub: &Arc<Sub>| sub.until == Until::WorkerGone;
            let (leaving, staying): (Vec<_>, Vec<_>) = all.into_iter().partition(ends);
            if !staying.is_empty() {
                subs.insert(worker_id.to_owned(), staying);
            }
            leaving
        };
        for sub in leaving {
            self.inner.push_sentinel(&sub);
        }
    }

    /// Closes the bus: every subscriber gets the sentinel, later events are
    /// discarded and later subscriptions start already closed. Idempotent.
    pub fn close(&self) {
        let subs = {
            let mut registry = lock(&self.inner.registry);
            registry.closed = true;
            std::mem::take(&mut registry.subs)
        };
        for sub in subs.into_values().flatten() {
            self.inner.push_sentinel(&sub);
        }
    }

    /// Subscribes to `worker_id` until its worker goes. `event_types` of `None` accepts every type;
    /// `pattern` of `None` skips screen filtering.
    ///
    /// # Errors
    /// [`EventBusError`] at the subscriber cap or for a refused pattern.
    pub fn watch(
        &self,
        worker_id: &str,
        event_types: Option<&[&str]>,
        pattern: Option<&str>,
    ) -> Result<Subscription, EventBusError> {
        self.watch_until(worker_id, event_types, pattern, Until::WorkerGone)
    }

    /// As [`watch`](Self::watch), but for as long as `until` says.
    ///
    /// # Errors
    /// As for [`watch`](Self::watch).
    pub fn watch_until(
        &self,
        worker_id: &str,
        event_types: Option<&[&str]>,
        pattern: Option<&str>,
        until: Until,
    ) -> Result<Subscription, EventBusError> {
        let max = self.inner.max_subscribers_per_worker;
        let full = |registry: &Registry| {
            if registry.subs.get(worker_id).map_or(0, Vec::len) >= max {
                Err(EventBusError::TooManySubscribers {
                    max,
                    worker_id: worker_id.to_owned(),
                })
            } else {
                Ok(())
            }
        };
        full(&lock(&self.inner.registry))?;
        let pattern = pattern.map(|p| self.compile(p)).transpose()?;
        let sub = Arc::new(Sub {
            id: self.inner.next_id.fetch_add(1, Ordering::Relaxed),
            worker_id: worker_id.to_owned(),
            event_types: event_types.map(|t| t.iter().map(|&s| s.to_owned()).collect()),
            pattern,
            until,
            queue: Mutex::default(),
            ready: Notify::new(),
        });
        let closed = {
            // Checked again under the lock that inserts, so racing watchers
            // cannot exceed the cap.
            let mut registry = lock(&self.inner.registry);
            full(&registry)?;
            if !registry.closed {
                let list = registry.subs.entry(worker_id.to_owned()).or_default();
                list.push(sub.clone());
            }
            registry.closed
        };
        if closed {
            self.inner.push_sentinel(&sub);
        }
        Ok(Subscription {
            bus: self.inner.clone(),
            sub,
        })
    }

    /// A pattern to filter on the screen by, within the limits of the bus.
    pub(super) fn compile(&self, pattern: &str) -> Result<ScreenPattern, PatternError> {
        let regex = compile(pattern, self.inner.max_pattern_length, Flags::NONE)?;
        let max_chars = self.inner.max_match_input_chars;
        Ok(ScreenPattern { regex, max_chars })
    }

    /// Active subscriptions for `worker_id`.
    #[must_use]
    pub fn subscriber_count(&self, worker_id: &str) -> usize {
        lock(&self.inner.registry)
            .subs
            .get(worker_id)
            .map_or(0, Vec::len)
    }
}
