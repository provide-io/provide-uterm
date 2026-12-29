// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Injectable time sources (Go `hub/clock.go`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

/// Most sleep arguments a [`ManualClock`] remembers; older ones are discarded.
const MAX_RECORDED_SLEEPS: usize = 100_000;

/// The two time sources the services read (Python `time.monotonic` and
/// `time.time`) plus the sleep used by polling.
///
/// Go's `Sleep` takes a context and returns its error; here a sleep is
/// cancelled by dropping the future, so there is nothing to return.
#[async_trait]
pub trait Clock: Send + Sync {
    /// Seconds from an arbitrary origin, non-decreasing on the real clock.
    fn monotonic(&self) -> f64;
    /// Unix wall-clock seconds.
    fn wall(&self) -> f64;
    /// Waits for `seconds`; non-positive and NaN values return at once.
    async fn sleep(&self, seconds: f64);
}

/// A clock shared between services.
pub type SharedClock = Arc<dyn Clock>;

/// The production [`Clock`].
#[derive(Debug, Clone)]
pub struct RealClock {
    base: Instant,
}

impl RealClock {
    /// A clock whose monotonic reading starts at zero now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            base: Instant::now(),
        }
    }
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Clock for RealClock {
    fn monotonic(&self) -> f64 {
        self.base.elapsed().as_secs_f64()
    }

    fn wall(&self) -> f64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => after.as_secs_f64(),
            Err(before) => -before.duration().as_secs_f64(),
        }
    }

    async fn sleep(&self, seconds: f64) {
        if seconds.is_nan() || seconds <= 0.0 {
            return;
        }
        // Infinite or unrepresentably long waits saturate.
        let wait = Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX);
        tokio::time::sleep(wait).await;
    }
}

/// A new production clock (Go `NewRealClock`).
#[must_use]
pub fn new_real_clock() -> SharedClock {
    Arc::new(RealClock::new())
}

/// `clock`, or a fresh real clock when it is `None` (Go's nil clock).
#[must_use]
pub fn or_default_clock(clock: Option<SharedClock>) -> SharedClock {
    clock.unwrap_or_else(new_real_clock)
}

#[derive(Debug)]
struct ManualState {
    mono: f64,
    wall: f64,
    step: f64,
    sleeps: VecDeque<f64>,
}

/// A deterministic [`Clock`] driven by the caller. `sleep` never blocks: it
/// records its argument and advances the monotonic reading by the step
/// (default 1.0).
#[derive(Debug)]
pub struct ManualClock {
    state: Mutex<ManualState>,
}

impl ManualClock {
    /// A clock at monotonic 0 and the given wall time.
    #[must_use]
    pub fn new(wall: f64) -> Self {
        Self {
            state: Mutex::new(ManualState {
                mono: 0.0,
                wall,
                step: 1.0,
                sleeps: VecDeque::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ManualState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Overrides the per-sleep monotonic advance.
    pub fn set_step(&self, step: f64) {
        self.lock().step = step;
    }

    /// Overrides the monotonic reading.
    pub fn set_monotonic(&self, value: f64) {
        self.lock().mono = value;
    }

    /// Overrides the wall reading.
    pub fn set_wall(&self, value: f64) {
        self.lock().wall = value;
    }

    /// The recorded sleep arguments in call order (the latest 100 000).
    #[must_use]
    pub fn sleeps(&self) -> Vec<f64> {
        self.lock().sleeps.iter().copied().collect()
    }
}

#[async_trait]
impl Clock for ManualClock {
    fn monotonic(&self) -> f64 {
        self.lock().mono
    }

    fn wall(&self) -> f64 {
        self.lock().wall
    }

    async fn sleep(&self, seconds: f64) {
        let mut state = self.lock();
        if state.sleeps.len() >= MAX_RECORDED_SLEEPS {
            state.sleeps.pop_front();
        }
        state.sleeps.push_back(seconds);
        state.mono += state.step;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)] // manual clock values are exact
    use super::*;

    #[tokio::test]
    async fn real_clock_reads_and_sleeps() {
        let c = new_real_clock();
        let m0 = c.monotonic();
        c.sleep(0.001).await;
        assert!(c.monotonic() >= m0);
        assert!(c.wall() > 0.0);
        c.sleep(0.0).await;
        c.sleep(-1.0).await;
        c.sleep(f64::NAN).await;
        let _ = RealClock::default();
    }

    #[tokio::test(start_paused = true)]
    async fn long_sleeps_are_cancellable() {
        let c = RealClock::new();
        for seconds in [10.0, f64::MAX, f64::INFINITY] {
            let out = tokio::time::timeout(Duration::from_secs(1), c.sleep(seconds)).await;
            assert!(out.is_err());
        }
    }

    #[tokio::test]
    async fn manual_clock() {
        let c = ManualClock::new(5000.0);
        assert_eq!((c.wall(), c.monotonic()), (5000.0, 0.0));
        c.set_monotonic(100.0);
        c.set_wall(200.0);
        c.set_step(2.0);
        assert_eq!((c.wall(), c.monotonic()), (200.0, 100.0));
        c.sleep(0.5).await;
        assert_eq!(c.monotonic(), 102.0);
        assert_eq!(c.sleeps(), vec![0.5]);
    }

    #[test]
    fn or_default() {
        let c: SharedClock = Arc::new(ManualClock::new(1.0));
        assert!(Arc::ptr_eq(&or_default_clock(Some(c.clone())), &c));
        assert!(or_default_clock(None).wall() > 0.0);
    }
}
