// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `hub` — port of the Go package of the same name: the service objects that
//! arbitrate terminal-session leases, rate-limit endpoints and fan out events.
//!
//! Ported so far: the clock, the rate limiter, the event bus and the watch
//! pattern validator it depends on.

mod clock;
mod eventbus;
mod limiter;
mod patternsafety;

pub use clock::{new_real_clock, or_default_clock, Clock, ManualClock, RealClock, SharedClock};
pub use eventbus::{
    Delivery, Event, EventBus, EventBusError, EventBusOptions, MetricFn, PendingOverrideFn,
    Subscription, DEFAULT_MAX_QUEUE_BYTES, DEFAULT_MAX_QUEUE_DEPTH,
    DEFAULT_MAX_SUBSCRIBERS_PER_WORKER,
};
pub use limiter::{
    RateError, RateLimiter, TokenBucket, MIN_RATE_PER_SEC, REST_CLIENT_CACHE_MAX,
    REST_CLIENT_EVICT_COUNT,
};
pub use patternsafety::{
    validate_pattern_safety, validate_watch_pattern, PatternError, DEFAULT_MAX_MATCH_INPUT_CHARS,
    DEFAULT_MAX_PATTERN_LENGTH,
};
