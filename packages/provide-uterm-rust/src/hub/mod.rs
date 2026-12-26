// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `hub` — port of the Go package of the same name: who drives each terminal
//! session, and how frames move between workers and browsers.
//!
//! [`TermHub`] is the whole service. Go spreads its methods over service
//! objects; here they all sit on the hub, one file per service:
//!
//! | Go | Rust |
//! |----|------|
//! | `hub.Registry.X` | [`TermHub::registry`]`().x` |
//! | `hub.Limiter.X` | [`TermHub::limiter`]`().x` |
//! | `hub.Approvals.X` | [`TermHub::approvals`]`().x` |
//! | `hub.EventBus.X` | [`TermHub::event_bus`]`().x` |
//! | `hub.X`, `hub.State.X`, `hub.Lease.X`, `hub.Router.X`, `hub.Conn.X`, `hub.Presence.X`, `hub.Polling.X` | `hub.x` |
//!
//! # Locks
//!
//! [`WorkerRegistry`] owns the only lock over worker and browser state; see
//! there. It is never held across an `await` or a call to anything supplied by
//! the hub's user. A transition that has to talk to a worker reserves that
//! worker first, and competing transitions wait for the reservation, at most
//! five seconds. Every single socket write is bounded by five seconds as well.
//!
//! # Cancellation
//!
//! Transitions that pause, resume or type into a worker run to their end even
//! if the future that asked for them is dropped, so a client hanging up leaves
//! no worker paused. They need a Tokio runtime.

mod announcements;
mod approvals;
mod approvals_resolve;
mod browser_input;
mod clock;
mod connection;
mod connection_browser;
mod encode;
mod errors;
mod event_reader;
mod eventbus;
mod ext;
mod input_reservation;
mod lease;
mod lease_acquire;
mod lease_expiry;
mod limiter;
mod models;
mod polling;
mod registry;
mod reservation;
mod rest_input;
mod resthelpers;
mod resume;
mod router_behavioral;
mod router_broadcast;
mod router_events;
mod router_redaction;
mod semantics;
mod socket;
mod store;
mod store_policy;
mod termhub;
#[cfg(test)]
mod tests;
mod turns;
pub(crate) use turns::Collaboration;
mod waiting;

pub use approvals::{
    ApprovalAddError, ApprovalRequest, ApprovalStatus, InMemoryApprovalStore, InvalidFinalStatus,
    MAX_APPROVAL_REQUESTS,
};
pub use approvals_resolve::ApprovalResolution;
pub use browser_input::{HoldOutcome, InputOutcome};
pub use clock::{new_real_clock, or_default_clock, Clock, ManualClock, RealClock, SharedClock};
pub use connection_browser::{BrowserDisconnect, BrowserRegistration, BrowserStateSnapshot};
pub use encode::{encode_browser_frame, encode_worker_frame};
pub use errors::{
    HijackDenied, HubError, InputModeDenied, InvalidInputModeError, InvalidRole, OwnedInputDenied,
    PolicyGateError, PromptRegexError, PromptRegexErrorKind, ResumeStoreError, RoleResolveError,
    WebSocketRejection, WorkerNotFound, TUNNEL_STEPPED,
};
pub use event_reader::{EventReader, Unread, WatchError};
pub use eventbus::{
    Delivery, Event, EventBus, EventBusError, EventBusOptions, MetricFn, PendingOverrideFn,
    Subscription, Until, DEFAULT_MAX_MATCH_INPUT_CHARS, DEFAULT_MAX_PATTERN_LENGTH,
    DEFAULT_MAX_QUEUE_BYTES, DEFAULT_MAX_QUEUE_DEPTH, DEFAULT_MAX_SUBSCRIBERS_PER_WORKER,
};
pub use ext::{
    BehavioralAuditGate, BehavioralThresholds, ConnectionHeuristics, DefaultRulesOutputPolicyGate,
    IdentityProvider, NoOpOutputPolicyGate, OutputPolicyGate, PolicyAction, PolicyContext,
    PolicyDecision, PolicyGate, Principal, PrincipalRef, Role, RoleResolver, TelemetryEvent,
    TelemetrySink, DEFAULT_APPROVAL_TIMEOUT_S,
};
pub use lease::{compute_lease_expirations, HijackEvents};
pub use lease_acquire::{Release, RestHijackRequest};
pub use limiter::{
    RateError, RateLimiter, TokenBucket, MIN_RATE_PER_SEC, REST_CLIENT_CACHE_MAX,
    REST_CLIENT_EVICT_COUNT,
};
pub use models::{parse_input_mode, Arrival, HijackLease, HijackSession, WorkerTermState};
pub use polling::GuardOutcome;
pub use registry::{SessionEnd, WorkerRegistry};
pub use rest_input::{RestInputError, RestInputOutcome};
pub use resthelpers::{
    compile_expect_regex, extract_prompt_id, snapshot_matches, MAX_EXPECT_REGEX_LEN,
};
pub(crate) use resume::new_resume_token;
pub use resume::{InMemoryResumeStore, ResumeSession, ResumeTokenStore};
pub use router_redaction::redact_frame_fields;
pub use semantics::split_commands;
pub use socket::{BrowserConn, BrowserSocket, SocketError, TunnelSender, WorkerConn, WorkerSocket};
pub use store::clamp_lease;
pub(crate) use waiting::{Waiting, MAX_WAITING_CHARS, TOO_SLOW, TOO_SLOW_REASON};

pub use termhub::{
    HijackChangedFn, IdFn, TermHub, TermHubConfig, WorkerEmptyFn, WorkerFrameOnInvalid,
};
