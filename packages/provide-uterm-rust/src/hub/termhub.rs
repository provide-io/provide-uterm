// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The hub's configuration and composition (Go `hub/termhub.go`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use futures_util::future::BoxFuture;
use provide_telemetry::{get_logger, Logger};
use serde_json::{Map, Value};
use subtle::ConstantTimeEq as _;
use tokio::task::JoinSet;

use super::approvals::InMemoryApprovalStore;
use super::clock::{or_default_clock, SharedClock};
use super::errors::PolicyGateError;
use super::eventbus::{EventBus, MetricFn};
use super::ext::{
    BehavioralAuditGate, BehavioralThresholds, IdentityProvider, OutputPolicyGate, PolicyGate,
    Role, RoleResolver, TelemetryEvent, TelemetrySink,
};
use super::limiter::{RateError, RateLimiter};
use super::registry::WorkerRegistry;
use super::reservation::Deadline;
use super::resume::ResumeTokenStore;
use crate::defaults::MAX_EVENT_DATA_CHARS;
use crate::pycompat::strip;
use crate::redaction::{RedactionRule, StreamRedactor};

/// Told when a hijack starts or ends: worker id, whether one is on, and its
/// owner. A failure or panic is logged and otherwise ignored.
pub type HijackChangedFn = Arc<
    dyn Fn(&str, bool, Option<&str>) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
        + Send
        + Sync,
>;

/// Runs in the background when the last browser of a worker leaves.
pub type WorkerEmptyFn = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

/// Mints request ids.
pub type IdFn = Arc<dyn Fn() -> String + Send + Sync>;

/// What to do with a worker frame that does not validate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkerFrameOnInvalid {
    /// Ignore the frame.
    #[default]
    Drop,
    /// Close the connection.
    Reject,
}

/// Settings of a [`TermHub`]. Numbers below their floor are raised to it.
#[derive(Clone)]
pub struct TermHubConfig {
    /// Seconds a dashboard lease runs (45; 1 to 600).
    pub dashboard_hijack_lease_s: i64,
    /// Largest inbound WebSocket message (1 MiB; at least 1 KiB).
    pub max_ws_message_bytes: usize,
    /// Most characters in one input frame (10 000; at least 100).
    pub max_input_chars: usize,
    /// Most characters buffered per browser (40 000; at least
    /// `max_input_chars`).
    pub max_buffer_chars: usize,
    /// Most characters of terminal data kept per event (8192; at least 256).
    pub max_event_data_chars: usize,
    /// Input frames per second a browser may send (30).
    pub browser_rate_limit_per_sec: f64,
    /// Other frames per second a browser may send (10; at least 0.1).
    pub browser_control_rate_limit_per_sec: f64,
    /// REST hijack acquires per second (5).
    pub rest_acquire_rate_limit_per_sec: f64,
    /// REST sends per second (20).
    pub rest_send_rate_limit_per_sec: f64,
    /// Bearer token workers and tunnel agents must present. Without one, or
    /// with a blank one, none is admitted.
    pub worker_token: Option<String>,
    /// Admits everybody as a worker where there is no `worker_token` (false).
    /// A worker answers for its session, so this is for a hub that only
    /// trusted programs can reach.
    pub allow_workers_without_token: bool,
    /// Policy for malformed worker frames.
    pub worker_frame_on_invalid: WorkerFrameOnInvalid,
    /// Action when a joining browser waits five seconds for a fresh screen.
    pub join_screen_timeout: crate::serverconfig::JoinScreenTimeout,
    /// Events kept per worker (2000; at least 1).
    pub event_deque_maxlen: usize,
    /// Where resume tokens live; `None` disables resuming.
    pub resume_store: Option<Arc<dyn ResumeTokenStore>>,
    /// Seconds a resume token lives (300; at least 1).
    pub resume_ttl_s: f64,
    /// Receives every event.
    pub event_bus: Option<Arc<EventBus>>,
    /// Seconds an idle WebSocket stays open (14 400; at least 10).
    pub ws_idle_timeout_s: f64,
    /// Judges browser input; `None` allows everything.
    pub policy_gate: Option<Arc<dyn PolicyGate>>,
    /// Resolves principals; `None` reads them off the connection.
    pub identity_provider: Option<Arc<dyn IdentityProvider>>,
    /// Whether a principal's roles are taken as they are (the default) or
    /// derived from its claims.
    pub delegate_roles: bool,
    /// Chooses output redaction; `None` redacts nothing but the event ring.
    pub output_policy_gate: Option<Arc<dyn OutputPolicyGate>>,
    /// Judges typing behaviour; `None` allows everything.
    pub behavioral_audit_gate: Option<Arc<dyn BehavioralAuditGate>>,
    /// Handed to the audit gate.
    pub behavioral_thresholds: BehavioralThresholds,
    /// Seconds between audits (30; at least 1).
    pub behavioral_audit_interval_s: f64,
    /// Receives lifecycle events.
    pub telemetry_sink: Option<Arc<dyn TelemetrySink>>,
    /// Browser connections per authenticated subject (25; at least 1).
    pub max_connections_per_principal: usize,
    /// Workers (10 000; at least 1).
    pub max_workers: usize,
    /// Told about hijack changes.
    pub on_hijack_changed: Option<HijackChangedFn>,
    /// Receives metrics.
    pub on_metric: Option<MetricFn>,
    /// Decides browser roles; `None` makes everyone a viewer.
    pub resolve_browser_role: Option<Arc<dyn RoleResolver>>,
    /// Runs when a worker's last browser leaves.
    pub on_worker_empty: Option<WorkerEmptyFn>,
    /// Time source; `None` is the real clock.
    pub clock: Option<SharedClock>,
    /// Mints request ids; `None` makes version 4 UUIDs.
    pub id_gen: Option<IdFn>,
}

impl Default for TermHubConfig {
    fn default() -> Self {
        Self {
            dashboard_hijack_lease_s: 45,
            max_ws_message_bytes: 1_048_576,
            max_input_chars: 10_000,
            max_buffer_chars: 40_000,
            max_event_data_chars: MAX_EVENT_DATA_CHARS,
            browser_rate_limit_per_sec: 30.0,
            browser_control_rate_limit_per_sec: 10.0,
            rest_acquire_rate_limit_per_sec: 5.0,
            rest_send_rate_limit_per_sec: 20.0,
            worker_token: None,
            allow_workers_without_token: false,
            worker_frame_on_invalid: WorkerFrameOnInvalid::Drop,
            join_screen_timeout: crate::serverconfig::JoinScreenTimeout::Keep,
            event_deque_maxlen: 2000,
            resume_store: None,
            resume_ttl_s: 300.0,
            event_bus: None,
            ws_idle_timeout_s: 14_400.0,
            policy_gate: None,
            identity_provider: None,
            delegate_roles: true,
            output_policy_gate: None,
            behavioral_audit_gate: None,
            behavioral_thresholds: BehavioralThresholds::default(),
            behavioral_audit_interval_s: 30.0,
            telemetry_sink: None,
            max_connections_per_principal: 25,
            max_workers: 10_000,
            on_hijack_changed: None,
            on_metric: None,
            resolve_browser_role: None,
            on_worker_empty: None,
            clock: None,
            id_gen: None,
        }
    }
}

impl std::fmt::Debug for TermHubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TermHubConfig").finish_non_exhaustive()
    }
}

/// `value` raised to `floor`; NaN becomes the floor.
fn at_least(value: f64, floor: f64) -> f64 {
    if value.is_finite() {
        value.max(floor)
    } else {
        floor
    }
}

fn clamp_dashboard_lease(seconds: i64) -> u32 {
    u32::try_from(seconds.clamp(1, 600)).unwrap_or(1)
}

/// Compiled rule sets kept, one per role in practice.
const REDACTOR_CACHE: usize = 8;

type CachedRedactor = (Vec<RedactionRule>, Arc<StreamRedactor>);

struct Shared {
    config: TermHubConfig,
    clock: SharedClock,
    dashboard_lease_s: AtomicU32,
    limiter: RateLimiter,
    approvals: InMemoryApprovalStore,
    event_redactor: OnceLock<StreamRedactor>,
    redactors: Mutex<Vec<CachedRedactor>>,
    tasks: Mutex<JoinSet<()>>,
}

/// The hub: arbitrates who drives each terminal session and moves frames
/// between workers and browsers.
///
/// Cloning gives another handle to the same hub. See the module documentation
/// for how its methods map to the Go services, and
/// [`WorkerRegistry`] for the lock discipline.
#[derive(Clone)]
pub struct TermHub {
    pub(super) registry: Arc<WorkerRegistry>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for TermHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TermHub").finish_non_exhaustive()
    }
}

impl TermHub {
    /// Builds a hub.
    ///
    /// # Errors
    /// [`RateError`] when a REST rate limit is not a positive number.
    pub fn new(config: TermHubConfig) -> Result<Self, RateError> {
        let max_input_chars = config.max_input_chars.max(100);
        let config = TermHubConfig {
            max_ws_message_bytes: config.max_ws_message_bytes.max(1024),
            max_input_chars,
            max_buffer_chars: config.max_buffer_chars.max(max_input_chars),
            max_event_data_chars: config.max_event_data_chars.max(256),
            browser_control_rate_limit_per_sec: at_least(
                config.browser_control_rate_limit_per_sec,
                0.1,
            ),
            event_deque_maxlen: config.event_deque_maxlen.max(1),
            resume_ttl_s: at_least(config.resume_ttl_s, 1.0),
            ws_idle_timeout_s: at_least(config.ws_idle_timeout_s, 10.0),
            behavioral_audit_interval_s: at_least(config.behavioral_audit_interval_s, 1.0),
            max_connections_per_principal: config.max_connections_per_principal.max(1),
            max_workers: config.max_workers.max(1),
            ..config
        };
        let clock = or_default_clock(config.clock.clone());
        let limiter = RateLimiter::new(
            config.rest_acquire_rate_limit_per_sec,
            config.rest_send_rate_limit_per_sec,
            clock.clone(),
        )?;
        Ok(Self {
            registry: Arc::new(WorkerRegistry::new()),
            shared: Arc::new(Shared {
                dashboard_lease_s: AtomicU32::new(clamp_dashboard_lease(
                    config.dashboard_hijack_lease_s,
                )),
                approvals: InMemoryApprovalStore::new(clock.clone()),
                limiter,
                clock,
                config,
                event_redactor: OnceLock::new(),
                redactors: Mutex::default(),
                tasks: Mutex::default(),
            }),
        })
    }

    /// The effective settings, floors applied.
    #[must_use]
    pub fn config(&self) -> &TermHubConfig {
        &self.shared.config
    }

    /// The worker table.
    #[must_use]
    pub fn registry(&self) -> &WorkerRegistry {
        &self.registry
    }

    /// The approval store.
    #[must_use]
    pub fn approvals(&self) -> &InMemoryApprovalStore {
        &self.shared.approvals
    }

    /// The REST rate limiter.
    #[must_use]
    pub fn limiter(&self) -> &RateLimiter {
        &self.shared.limiter
    }

    /// The event bus.
    #[must_use]
    pub fn event_bus(&self) -> Option<&Arc<EventBus>> {
        self.shared.config.event_bus.as_ref()
    }

    /// The resume-token store.
    #[must_use]
    pub fn resume_store(&self) -> Option<&Arc<dyn ResumeTokenStore>> {
        self.shared.config.resume_store.as_ref()
    }

    /// The time source every lease is measured by.
    #[must_use]
    pub fn clock(&self) -> &SharedClock {
        &self.shared.clock
    }

    pub(super) fn monotonic(&self) -> f64 {
        self.shared.clock.monotonic()
    }

    pub(super) fn wall(&self) -> f64 {
        self.shared.clock.wall()
    }

    /// A monotonic time as wall time, for clients.
    #[must_use]
    pub fn mono_to_wall(&self, monotonic: f64) -> f64 {
        self.wall() + (monotonic - self.monotonic())
    }

    /// Seconds a dashboard lease runs.
    #[must_use]
    pub fn dashboard_hijack_lease_s(&self) -> u32 {
        self.shared.dashboard_lease_s.load(Ordering::Relaxed)
    }

    /// Changes how long dashboard leases run, clamped to 1 to 600 seconds.
    pub fn set_dashboard_hijack_lease_s(&self, seconds: i64) {
        self.shared
            .dashboard_lease_s
            .store(clamp_dashboard_lease(seconds), Ordering::Relaxed);
    }

    /// When a dashboard lease granted or extended at `now` lapses.
    pub(super) fn dashboard_expiry(&self, now: f64, lease_s: Option<i64>) -> f64 {
        let ttl = lease_s.map_or_else(|| self.dashboard_hijack_lease_s(), clamp_dashboard_lease);
        now + f64::from(ttl)
    }

    /// Input frames per second a browser may send.
    #[must_use]
    pub fn browser_rate_limit_per_sec(&self) -> f64 {
        self.shared.config.browser_rate_limit_per_sec
    }

    /// Other frames per second a browser may send.
    #[must_use]
    pub fn browser_control_rate_limit_per_sec(&self) -> f64 {
        self.shared.config.browser_control_rate_limit_per_sec
    }

    /// Largest inbound WebSocket message.
    #[must_use]
    pub fn max_ws_message_bytes(&self) -> usize {
        self.shared.config.max_ws_message_bytes
    }

    /// Most characters in one input frame.
    #[must_use]
    pub fn max_input_chars(&self) -> usize {
        self.shared.config.max_input_chars
    }

    /// Policy for malformed worker frames.
    #[must_use]
    pub fn worker_frame_on_invalid(&self) -> WorkerFrameOnInvalid {
        self.shared.config.worker_frame_on_invalid
    }

    /// The token workers must present, unless there is none to speak of.
    fn worker_token(&self) -> Option<&str> {
        let token = self.shared.config.worker_token.as_deref()?;
        (!strip(token).is_empty()).then_some(token)
    }

    /// Whether `presented` is the workers' token; never when there is none.
    #[must_use]
    pub fn is_worker_token(&self, presented: &str) -> bool {
        self.worker_token()
            .is_some_and(|token| token.as_bytes().ct_eq(presented.as_bytes()).into())
    }

    /// Whether a peer that presents `presented`, empty for nothing, may
    /// register a worker.
    #[must_use]
    pub fn admits_worker(&self, presented: &str) -> bool {
        match self.worker_token() {
            Some(_) => self.is_worker_token(presented),
            None => self.shared.config.allow_workers_without_token,
        }
    }

    pub(super) fn new_id(&self) -> String {
        self.shared
            .config
            .id_gen
            .as_ref()
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), |generate| generate())
    }

    pub(super) fn log() -> Logger {
        get_logger(Some("uterm.hub"))
    }

    /// The redactor of the event ring: the built-in rules.
    pub(super) fn event_redactor(&self) -> &StreamRedactor {
        self.shared.event_redactor.get_or_init(|| {
            // The built-in rules are within every limit; see the tests.
            StreamRedactor::new(&crate::redaction::default_rules()).unwrap_or_default()
        })
    }

    /// The compiled form of a gate's rules.
    ///
    /// # Errors
    /// When the rules exceed a limit: nothing may then be sent unredacted.
    pub(super) fn redactor(
        &self,
        rules: &[RedactionRule],
    ) -> Result<Arc<StreamRedactor>, PolicyGateError> {
        let cache = || {
            self.shared
                .redactors
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if let Some((_, hit)) = cache().iter().find(|(key, _)| key == rules) {
            return Ok(Arc::clone(hit));
        }
        let compiled =
            Arc::new(StreamRedactor::new(rules).map_err(|e| PolicyGateError(e.to_string()))?);
        let mut cache = cache();
        if cache.len() >= REDACTOR_CACHE {
            cache.remove(0);
        }
        cache.push((rules.to_vec(), Arc::clone(&compiled)));
        Ok(compiled)
    }

    /// Runs `task` until it ends or the hub shuts down.
    ///
    /// Must be called within a Tokio runtime.
    pub fn spawn_background(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut tasks = self
            .shared
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    /// Cancels every background task and waits for them, returning how many
    /// did not finish on their own.
    pub async fn shutdown(&self) -> usize {
        let mut tasks = std::mem::take(
            &mut *self
                .shared
                .tasks
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        tasks.abort_all();
        let mut cancelled = 0;
        while let Some(ended) = tasks.join_next().await {
            cancelled += usize::from(ended.is_err());
        }
        if cancelled > 0 {
            Self::log().info(&format!(
                "hub_shutdown cancelled_background_tasks={cancelled}"
            ));
        }
        cancelled
    }

    /// Reports a lifecycle event. Failures, delays and absence of a sink never
    /// reach the caller.
    pub(crate) async fn emit_telemetry(
        &self,
        event_type: &str,
        worker_id: &str,
        principal: Option<&str>,
        role: Option<Role>,
        metadata: Map<String, Value>,
    ) {
        let Some(sink) = &self.shared.config.telemetry_sink else {
            return;
        };
        let event = TelemetryEvent {
            event_type: event_type.to_owned(),
            worker_id: worker_id.to_owned(),
            principal: principal.map(str::to_owned),
            role,
            metadata,
            timestamp: self.wall(),
        };
        let _ = Deadline::operation().run(sink.emit(event)).await;
    }
}
