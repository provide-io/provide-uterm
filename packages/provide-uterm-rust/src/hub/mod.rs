// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `hub` — port of the Go package of the same name: the service objects that
//! arbitrate terminal-session leases, rate-limit endpoints and fan out events.

mod approvals;
mod clock;
mod errors;
mod eventbus;
mod ext;
mod limiter;
mod patternsafety;
mod resthelpers;
mod resume;
mod semantics;
mod socket;

pub use approvals::{
    ApprovalAddError, ApprovalRequest, ApprovalStatus, InMemoryApprovalStore, InvalidFinalStatus,
    MAX_APPROVAL_REQUESTS,
};
pub use clock::{new_real_clock, or_default_clock, Clock, ManualClock, RealClock, SharedClock};
pub use errors::{
    HijackDenied, HubError, InputModeDenied, InvalidInputModeError, InvalidRole, OwnedInputDenied,
    PolicyGateError, PromptRegexError, PromptRegexErrorKind, ResumeStoreError, RoleResolveError,
    WebSocketRejection, WorkerNotFound,
};
pub use eventbus::{
    Delivery, Event, EventBus, EventBusError, EventBusOptions, MetricFn, PendingOverrideFn,
    Subscription, DEFAULT_MAX_QUEUE_BYTES, DEFAULT_MAX_QUEUE_DEPTH,
    DEFAULT_MAX_SUBSCRIBERS_PER_WORKER,
};
pub use ext::{
    BehavioralAuditGate, BehavioralThresholds, ConnectionHeuristics, DefaultRulesOutputPolicyGate,
    IdentityProvider, NoOpOutputPolicyGate, OutputPolicyGate, PolicyAction, PolicyContext,
    PolicyDecision, PolicyGate, Principal, PrincipalRef, Role, RoleResolver, TelemetryEvent,
    TelemetrySink, DEFAULT_APPROVAL_TIMEOUT_S,
};
pub use limiter::{
    RateError, RateLimiter, TokenBucket, MIN_RATE_PER_SEC, REST_CLIENT_CACHE_MAX,
    REST_CLIENT_EVICT_COUNT,
};
pub use patternsafety::{
    validate_pattern_safety, validate_watch_pattern, PatternError, DEFAULT_MAX_MATCH_INPUT_CHARS,
    DEFAULT_MAX_PATTERN_LENGTH,
};
pub use resthelpers::{
    compile_expect_regex, extract_prompt_id, snapshot_matches, MAX_EXPECT_REGEX_LEN,
};
pub use resume::{InMemoryResumeStore, ResumeSession, ResumeTokenStore};
pub use semantics::split_commands;
pub use socket::{BrowserConn, BrowserSocket, SocketError, TunnelSender, WorkerConn, WorkerSocket};
