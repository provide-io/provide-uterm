// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Token buckets and the REST rate limiter (Go `hub/ratelimit.go` and
//! `hub/limiter.go`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};

use super::clock::SharedClock;

/// The tightest rate (tokens/sec) a bucket-backed policy may be configured
/// with.
///
/// A [`TokenBucket`]'s default burst is one second of its own rate, so below
/// 1/sec it can never hold a whole token and denies every call forever. The
/// server config refuses lower rates and [`RateLimiter`] clamps to this.
pub const MIN_RATE_PER_SEC: f64 = 1.0;

/// Most per-client buckets cached for each purpose.
pub const REST_CLIENT_CACHE_MAX: usize = 1024;
/// How many least-recently-used buckets are dropped on overflow.
pub const REST_CLIENT_EVICT_COUNT: usize = REST_CLIENT_CACHE_MAX / 2;

/// A rejected rate or burst parameter.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
pub enum RateError {
    /// NaN or infinite.
    #[error("{name} must be finite")]
    NotFinite {
        /// Parameter name.
        name: &'static str,
    },
    /// Below zero.
    #[error("{name} must not be negative: {value}")]
    Negative {
        /// Parameter name.
        name: &'static str,
        /// Rejected value.
        value: f64,
    },
}

fn finite(name: &'static str, value: f64) -> Result<f64, RateError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(RateError::NotFinite { name })
    }
}

fn non_negative(name: &'static str, value: f64) -> Result<f64, RateError> {
    if finite(name, value)? < 0.0 {
        Err(RateError::Negative { name, value })
    } else {
        Ok(value)
    }
}

/// A token bucket. Not internally synchronised: `allow` takes `&mut self`.
pub struct TokenBucket {
    rate: f64,
    burst: f64,
    tokens: f64,
    last_refill: f64,
    clock: SharedClock,
}

impl std::fmt::Debug for TokenBucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenBucket")
            .field("rate", &self.rate)
            .field("burst", &self.burst)
            .field("tokens", &self.tokens)
            .finish_non_exhaustive()
    }
}

impl TokenBucket {
    /// A full bucket refilling at `rate_per_sec`; `burst` defaults to the rate.
    ///
    /// # Errors
    /// [`RateError`] if either value is negative or not finite. Zero is
    /// allowed, as in the reference: a zero-rate bucket never refills.
    pub fn new(
        rate_per_sec: f64,
        burst: Option<f64>,
        clock: SharedClock,
    ) -> Result<Self, RateError> {
        let rate = non_negative("rate_per_sec", rate_per_sec)?;
        let burst = non_negative("burst", burst.unwrap_or(rate))?;
        Ok(Self::unchecked(rate, burst, clock))
    }

    fn unchecked(rate: f64, burst: f64, clock: SharedClock) -> Self {
        let last_refill = clock.monotonic();
        Self {
            rate,
            burst,
            tokens: burst,
            last_refill,
            clock,
        }
    }

    /// Takes one token if available.
    ///
    /// A clock that steps backwards refills nothing and does not move the
    /// refill mark, so the balance can neither go negative nor be refilled
    /// twice for the same interval.
    pub fn allow(&mut self) -> bool {
        let now = self.clock.monotonic();
        if now.is_finite() {
            // max() also turns the NaN of `inf * 0.0` into no refill.
            let refill = ((now - self.last_refill) * self.rate).max(0.0);
            self.tokens = (self.tokens + refill).min(self.burst);
            if now > self.last_refill || !self.last_refill.is_finite() {
                self.last_refill = now;
            }
        }
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Refill rate in tokens per second.
    #[must_use]
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Largest balance the bucket holds.
    #[must_use]
    pub fn burst(&self) -> f64 {
        self.burst
    }

    /// Balance as of the last `allow`.
    #[must_use]
    pub fn tokens(&self) -> f64 {
        self.tokens
    }
}

/// Recency-ordered per-client buckets. Sequence numbers order the entries,
/// lowest first being the least recently used.
struct LruBuckets {
    max: usize,
    evict: usize,
    next: u64,
    order: BTreeMap<u64, String>,
    entries: HashMap<String, (u64, TokenBucket)>,
}

impl LruBuckets {
    fn new(max: usize, evict: usize) -> Self {
        Self {
            max,
            evict,
            next: 0,
            order: BTreeMap::new(),
            entries: HashMap::new(),
        }
    }

    /// Inserts or replaces at the most-recent end.
    fn set(&mut self, key: &str, bucket: TokenBucket) {
        if let Some((seq, _)) = self.entries.remove(key) {
            self.order.remove(&seq);
        }
        self.next = self.next.wrapping_add(1);
        self.order.insert(self.next, key.to_owned());
        self.entries.insert(key.to_owned(), (self.next, bucket));
    }

    /// Get-or-create, move to the most-recent end, evict, then consume. The
    /// key just touched is the newest, so eviction never removes it.
    fn allow(&mut self, key: &str, rate: f64, clock: &SharedClock) -> bool {
        let bucket = match self.entries.remove(key) {
            Some((seq, bucket)) => {
                self.order.remove(&seq);
                bucket
            }
            None => TokenBucket::unchecked(rate, rate, clock.clone()),
        };
        self.set(key, bucket);
        self.evict_if_full();
        self.entries
            .get_mut(key)
            .is_some_and(|(_, bucket)| bucket.allow())
    }

    fn evict_if_full(&mut self) {
        if self.entries.len() <= self.max {
            return;
        }
        for _ in 0..self.evict {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            self.entries.remove(&key);
        }
    }
}

struct Policy {
    global: TokenBucket,
    per_client: LruBuckets,
}

impl Policy {
    fn new(rate: f64, clock: &SharedClock) -> Self {
        Self {
            global: TokenBucket::unchecked(rate, rate, clock.clone()),
            per_client: LruBuckets::new(REST_CLIENT_CACHE_MAX, REST_CLIENT_EVICT_COUNT),
        }
    }

    /// Per-client first; a denial there leaves the global bucket untouched.
    fn allow(&mut self, client_id: &str, rate: f64, clock: &SharedClock) -> bool {
        self.per_client.allow(client_id, rate, clock) && self.global.allow()
    }
}

/// Per-purpose limits for the hub REST endpoints (hijack acquire and send):
/// each has a global bucket plus an LRU-capped per-client cache, and a request
/// must pass both. Safe to share between threads.
pub struct RateLimiter {
    acquire_rate: f64,
    send_rate: f64,
    acquire: Mutex<Policy>,
    send: Mutex<Policy>,
    clock: SharedClock,
}

impl std::fmt::Debug for RateLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateLimiter")
            .field("acquire_rate", &self.acquire_rate)
            .field("send_rate", &self.send_rate)
            .finish_non_exhaustive()
    }
}

impl RateLimiter {
    /// Builds a limiter; rates below [`MIN_RATE_PER_SEC`] (including zero and
    /// negative ones) are raised to it.
    ///
    /// # Errors
    /// [`RateError::NotFinite`] for a NaN or infinite rate.
    pub fn new(
        rest_acquire_rate: f64,
        rest_send_rate: f64,
        clock: SharedClock,
    ) -> Result<Self, RateError> {
        let acquire_rate = finite("rest_acquire_rate", rest_acquire_rate)?.max(MIN_RATE_PER_SEC);
        let send_rate = finite("rest_send_rate", rest_send_rate)?.max(MIN_RATE_PER_SEC);
        Ok(Self {
            acquire_rate,
            send_rate,
            acquire: Mutex::new(Policy::new(acquire_rate, &clock)),
            send: Mutex::new(Policy::new(send_rate, &clock)),
            clock,
        })
    }

    /// Configured tokens/sec for REST acquire.
    #[must_use]
    pub fn acquire_rate(&self) -> f64 {
        self.acquire_rate
    }

    /// Configured tokens/sec for REST send.
    #[must_use]
    pub fn send_rate(&self) -> f64 {
        self.send_rate
    }

    /// Whether `client_id` passes both acquire limits.
    pub fn allow_rest_acquire(&self, client_id: &str) -> bool {
        self.acquire
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(client_id, self.acquire_rate, &self.clock)
    }

    /// Whether `client_id` passes both send limits.
    pub fn allow_rest_send(&self, client_id: &str) -> bool {
        self.send
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(client_id, self.send_rate, &self.clock)
    }
}

#[cfg(test)]
#[path = "limiter_tests.rs"]
mod tests;
