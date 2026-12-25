// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pause, step and watchdog primitives for a worker's automation loop.

use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::FutureExt as _;
use provide_telemetry::get_logger;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{lock, BridgeError};

const LOGGER: &str = "uterm.bridge.hijackable";

/// Checkpoints one step request lets through by default: one iteration of a
/// loop with a checkpoint before and after its work.
pub const DEFAULT_STEP_CHECKPOINTS: i64 = 2;
/// Most checkpoints that can be saved up, so a held-down step button cannot
/// let the loop run away.
const MAX_STEP_TOKENS: i64 = 100;
const DEFAULT_STUCK_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const MIN_CHECK_INTERVAL: Duration = Duration::from_millis(500);

/// Runs when the watchdog finds no progress.
pub type StuckCallback = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// Settings of [`Hijackable::start_watchdog`].
#[derive(Clone)]
pub struct WatchdogOptions {
    /// How long without progress counts as stuck (default 120 seconds).
    pub stuck_timeout: Duration,
    /// How often to look (default 5 seconds, at least half a second).
    pub check_interval: Duration,
    /// Called each time the worker is found stuck. A panic in it is logged.
    pub on_stuck: Option<StuckCallback>,
}

impl Default for WatchdogOptions {
    fn default() -> Self {
        Self {
            stuck_timeout: DEFAULT_STUCK_TIMEOUT,
            check_interval: DEFAULT_CHECK_INTERVAL,
            on_stuck: None,
        }
    }
}

impl fmt::Debug for WatchdogOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchdogOptions")
            .field("stuck_timeout", &self.stuck_timeout)
            .field("check_interval", &self.check_interval)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct State {
    hijacked: bool,
    step_tokens: i64,
    last_progress: Instant,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    resumed: Notify,
}

impl Shared {
    fn note_progress(&self) {
        lock(&self.state).last_progress = Instant::now();
    }
}

/// What a worker holds to be pausable by a human.
///
/// The automation loop calls [`await_if_hijacked`](Self::await_if_hijacked) at
/// its checkpoints; the hub pauses and resumes it with
/// [`set_hijacked`](Self::set_hijacked).
#[derive(Debug)]
pub struct Hijackable {
    shared: Arc<Shared>,
    watchdog: Mutex<Option<JoinHandle<()>>>,
}

impl Default for Hijackable {
    fn default() -> Self {
        Self::new()
    }
}

impl Hijackable {
    /// Not hijacked, no watchdog.
    #[must_use]
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    hijacked: false,
                    step_tokens: 0,
                    last_progress: Instant::now(),
                }),
                resumed: Notify::new(),
            }),
            watchdog: Mutex::new(None),
        }
    }

    /// Waits while hijacked, unless a step token lets this checkpoint through.
    ///
    /// A step granted while a checkpoint is already waiting does not release
    /// it, as in the reference; it counts from the next one.
    pub async fn await_if_hijacked(&self) {
        let resumed = {
            let mut state = lock(&self.shared.state);
            if !state.hijacked {
                return;
            }
            if state.step_tokens > 0 {
                state.step_tokens -= 1;
                return;
            }
            // Created under the lock: a resume after this wakes it even
            // before the first poll.
            self.shared.resumed.notified()
        };
        resumed.await;
    }

    /// Pauses or resumes the automation. Pausing drops steps granted earlier.
    pub fn set_hijacked(&self, enabled: bool) {
        let mut state = lock(&self.shared.state);
        if state.hijacked == enabled {
            return;
        }
        state.hijacked = enabled;
        if enabled {
            state.step_tokens = 0;
        } else {
            self.shared.resumed.notify_waiters();
        }
    }

    /// Lets the paused loop pass `checkpoints` more checkpoints
    /// ([`DEFAULT_STEP_CHECKPOINTS`] is one iteration). At most 100 are saved
    /// up, a negative count adds none, and nothing happens when not hijacked.
    pub fn request_step(&self, checkpoints: i64) {
        let mut state = lock(&self.shared.state);
        if state.hijacked {
            let total = state.step_tokens.saturating_add(checkpoints.max(0));
            state.step_tokens = total.min(MAX_STEP_TOKENS);
        }
    }

    /// Whether the worker is paused.
    #[must_use]
    pub fn is_hijacked(&self) -> bool {
        lock(&self.shared.state).hijacked
    }

    /// Checkpoints that will be let through while paused.
    #[must_use]
    pub fn step_tokens(&self) -> i64 {
        lock(&self.shared.state).step_tokens
    }

    /// Tells the watchdog that meaningful work happened.
    pub fn note_progress(&self) {
        self.shared.note_progress();
    }

    /// Starts calling `on_stuck` whenever no progress is noted for
    /// `stuck_timeout`. Time spent hijacked does not count. Does nothing while
    /// a watchdog runs; it stops with [`stop_watchdog`](Self::stop_watchdog)
    /// or when this value is dropped.
    ///
    /// # Errors
    ///
    /// [`BridgeError::NoRuntime`] outside a Tokio runtime.
    pub fn start_watchdog(&self, options: WatchdogOptions) -> Result<(), BridgeError> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| BridgeError::NoRuntime)?;
        let mut watchdog = lock(&self.watchdog);
        if watchdog.as_ref().is_none_or(JoinHandle::is_finished) {
            *watchdog = Some(runtime.spawn(watch(self.shared.clone(), options)));
        }
        Ok(())
    }

    /// Stops the watchdog, interrupting a callback in progress, and waits for
    /// it to end.
    pub async fn stop_watchdog(&self) {
        let task = lock(&self.watchdog).take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await; // it was aborted: there is no result.
        }
    }

    /// Resumes the worker and stops the watchdog, for a shutdown path.
    pub async fn cleanup_hijack(&self) {
        self.set_hijacked(false);
        self.stop_watchdog().await;
    }
}

impl Drop for Hijackable {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.watchdog).take() {
            task.abort();
        }
    }
}

async fn watch(shared: Arc<Shared>, options: WatchdogOptions) {
    let interval = options.check_interval.max(MIN_CHECK_INTERVAL);
    loop {
        tokio::time::sleep(interval).await;
        let (hijacked, idle) = {
            let state = lock(&shared.state);
            (state.hijacked, state.last_progress.elapsed())
        };
        if !hijacked && idle < options.stuck_timeout {
            continue;
        }
        if let Some(on_stuck) = options.on_stuck.as_ref().filter(|_| !hijacked) {
            // The callback is called inside the future, so a panic in either
            // part of it is caught.
            let call = AssertUnwindSafe(async { on_stuck().await });
            if call.catch_unwind().await.is_err() {
                get_logger(Some(LOGGER)).warn("watchdog on_stuck callback panicked");
            }
        }
        // Start over, so a slow recovery is not reported on every check.
        shared.note_progress();
    }
}
