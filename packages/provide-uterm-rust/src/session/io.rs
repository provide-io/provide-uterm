// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `provide.uterm.io`: waiting for prompts and sending input.

use std::time::Duration;

use serde_json::{Map, Value};
use tokio::time::Instant;

use super::{PromptDetection, Session, SessionError, Snapshot, MAX_SEND_BYTES, MAX_TIMEOUT};

/// Default total wait for a prompt.
pub const DEFAULT_PROMPT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default polling backstop.
pub const DEFAULT_PROMPT_READ_INTERVAL: Duration = Duration::from_millis(250);
/// Default fraction of the timeout after which a non-idle prompt is accepted.
pub const DEFAULT_PROMPT_IDLE_GRACE_RATIO: f64 = 0.8;
/// Default pause after sending input.
pub const DEFAULT_WAIT_AFTER: Duration = Duration::from_millis(200);

const MIN_WAIT: Duration = Duration::from_millis(1);

/// The accepted prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptResult {
    /// Screen text it was seen on.
    pub screen: String,
    /// Rule identifier.
    pub prompt_id: String,
    /// How the prompt wants input.
    pub input_type: String,
    /// Extracted values.
    pub kv_data: Option<Map<String, Value>>,
    /// Whether the screen was idle.
    pub is_idle: bool,
}

/// A detection plus the screen context it was seen on.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptCandidate {
    /// The detection.
    pub detection: PromptDetection,
    /// Screen text.
    pub screen: String,
    /// Screen digest.
    pub screen_hash: String,
    /// Capture time.
    pub captured_at: f64,
}

/// Why a candidate was passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// The screen is still changing.
    NotIdle,
    /// The prompt id does not contain the expected one.
    ExpectedMismatch,
    /// The acceptance callback said no.
    CallbackReject,
}

impl RejectReason {
    /// The reference's reason string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotIdle => "not_idle",
            Self::ExpectedMismatch => "expected_mismatch",
            Self::CallbackReject => "callback_reject",
        }
    }
}

/// Accepts or rejects a candidate.
pub type AcceptFn<'a> = Box<dyn FnMut(&PromptCandidate) -> bool + Send + 'a>;
/// Observes a candidate.
pub type SeenFn<'a> = Box<dyn FnMut(&PromptCandidate) + Send + 'a>;
/// Observes a rejection.
pub type RejectedFn<'a> = Box<dyn FnMut(&PromptCandidate, RejectReason) + Send + 'a>;
/// Observes the screen text on each poll.
pub type ScreenFn<'a> = Box<dyn FnMut(&str) + Send + 'a>;

/// Options of [`PromptWaiter::wait_for_prompt`]. `None` selects the default.
pub struct WaitOptions<'a> {
    /// Only accept prompts whose id contains this (empty: any).
    pub expected_prompt_id: String,
    /// Total wait.
    pub timeout: Option<Duration>,
    /// Polling backstop; must not be zero.
    pub read_interval: Option<Duration>,
    /// Acceptance filter.
    pub on_prompt_detected: Option<AcceptFn<'a>>,
    /// Told of every candidate.
    pub on_prompt_seen: Option<SeenFn<'a>>,
    /// Told of every rejection.
    pub on_prompt_rejected: Option<RejectedFn<'a>>,
    /// Wait for the screen to settle before returning.
    pub require_idle: bool,
    /// Accept a non-idle prompt after this fraction of the timeout.
    pub idle_grace_ratio: Option<f64>,
}

impl Default for WaitOptions<'_> {
    fn default() -> Self {
        Self {
            expected_prompt_id: String::new(),
            timeout: None,
            read_interval: None,
            on_prompt_detected: None,
            on_prompt_seen: None,
            on_prompt_rejected: None,
            require_idle: true,
            idle_grace_ratio: None,
        }
    }
}

/// The validated settings of one wait.
struct Limits {
    timeout: Duration,
    read_interval: Duration,
    grace: Duration,
}

impl Limits {
    fn new(options: &WaitOptions<'_>) -> Result<Self, SessionError> {
        let timeout = options.timeout.unwrap_or(DEFAULT_PROMPT_TIMEOUT);
        let read_interval = options
            .read_interval
            .unwrap_or(DEFAULT_PROMPT_READ_INTERVAL);
        let ratio = options
            .idle_grace_ratio
            .unwrap_or(DEFAULT_PROMPT_IDLE_GRACE_RATIO);
        if timeout > MAX_TIMEOUT {
            return Err(SessionError::InvalidParameter("timeout too long"));
        }
        if read_interval.is_zero() || read_interval > MAX_TIMEOUT {
            return Err(SessionError::InvalidParameter("read_interval out of range"));
        }
        if !(0.0..=1e6).contains(&ratio) {
            return Err(SessionError::InvalidParameter(
                "idle_grace_ratio out of range",
            ));
        }
        Ok(Self {
            timeout,
            read_interval,
            grace: timeout.mul_f64(ratio),
        })
    }
}

/// Waits for a prompt to appear in a session's snapshot.
pub struct PromptWaiter<'a, S: Session + ?Sized> {
    session: &'a S,
    on_screen_update: Option<ScreenFn<'a>>,
}

impl<'a, S: Session + ?Sized> PromptWaiter<'a, S> {
    /// A waiter over `session`.
    pub fn new(session: &'a S, on_screen_update: Option<ScreenFn<'a>>) -> Self {
        Self {
            session,
            on_screen_update,
        }
    }

    /// Poll until a matching prompt is detected.
    ///
    /// # Errors
    /// [`SessionError::Timeout`] when none appears, `Disconnected`,
    /// `InvalidParameter`, or the session's own failure.
    pub async fn wait_for_prompt(
        &mut self,
        mut options: WaitOptions<'_>,
    ) -> Result<PromptResult, SessionError> {
        let limits = Limits::new(&options)?;
        let start = Instant::now();
        while start.elapsed() < limits.timeout {
            if !self.session.is_connected() {
                return Err(SessionError::Disconnected);
            }
            let snapshot = self.session.snapshot();
            if let Some(update) = self.on_screen_update.as_mut() {
                update(&snapshot.screen);
            }
            let wait = match candidate(snapshot) {
                None => limits
                    .read_interval
                    .min(limits.timeout.saturating_sub(start.elapsed())),
                Some(found) => match self.judge(&found, start.elapsed(), &limits, &mut options) {
                    Ok(()) => return Ok(accept(found)),
                    Err(wait) => wait,
                },
            };
            self.session
                .wait_for_update(wait)
                .await
                .map_err(SessionError::Session)?;
        }
        Err(SessionError::Timeout(limits.timeout))
    }

    /// `Ok` to take the candidate, `Err(wait)` to poll again after `wait`.
    fn judge(
        &self,
        found: &PromptCandidate,
        elapsed: Duration,
        limits: &Limits,
        options: &mut WaitOptions<'_>,
    ) -> Result<(), Duration> {
        if let Some(seen) = options.on_prompt_seen.as_mut() {
            seen(found);
        }
        let mut reject = |reason| {
            if let Some(rejected) = options.on_prompt_rejected.as_mut() {
                rejected(found, reason);
            }
        };
        if options.require_idle && !found.detection.is_idle && elapsed < limits.grace {
            reject(RejectReason::NotIdle);
            let idle = self
                .session
                .seconds_until_idle()
                .and_then(|s| Duration::try_from_secs_f64(s.max(0.0)).ok())
                .unwrap_or(limits.read_interval);
            return Err(idle
                .min(limits.timeout.saturating_sub(elapsed))
                .max(MIN_WAIT));
        }
        if !found
            .detection
            .prompt_id
            .contains(&options.expected_prompt_id)
        {
            reject(RejectReason::ExpectedMismatch);
            return Err(limits.read_interval);
        }
        if let Some(accepts) = options.on_prompt_detected.as_mut() {
            if !accepts(found) {
                reject(RejectReason::CallbackReject);
                return Err(limits.read_interval);
            }
        }
        Ok(())
    }
}

fn candidate(snapshot: Snapshot) -> Option<PromptCandidate> {
    Some(PromptCandidate {
        detection: snapshot.prompt_detected?,
        screen: snapshot.screen,
        screen_hash: snapshot.screen_hash,
        captured_at: snapshot.captured_at,
    })
}

fn accept(found: PromptCandidate) -> PromptResult {
    PromptResult {
        screen: found.screen,
        prompt_id: found.detection.prompt_id,
        input_type: found.detection.input_type,
        kv_data: found.detection.kv_data,
        is_idle: found.detection.is_idle,
    }
}

/// How a prompt wants its input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InputType {
    /// Keys as they are, no newline.
    SingleKey,
    /// A single space.
    AnyKey,
    /// Keys followed by `\r`.
    #[default]
    MultiKey,
}

impl From<&str> for InputType {
    /// Any unrecognised name is `multi_key`, as in the reference.
    fn from(name: &str) -> Self {
        match name {
            "single_key" => Self::SingleKey,
            "any_key" => Self::AnyKey,
            _ => Self::MultiKey,
        }
    }
}

/// Sends keystrokes respecting input-type semantics.
pub struct InputSender<'a, S: Session + ?Sized> {
    session: &'a S,
}

impl<'a, S: Session + ?Sized> InputSender<'a, S> {
    /// A sender over `session`.
    #[must_use]
    pub fn new(session: &'a S) -> Self {
        Self { session }
    }

    /// Send `keys`, then pause for `wait_after` (`None`:
    /// [`DEFAULT_WAIT_AFTER`]; zero: no pause).
    ///
    /// # Errors
    /// `Disconnected`, `InvalidParameter`, or the session's own failure.
    pub async fn send_input(
        &self,
        keys: &str,
        input_type: InputType,
        wait_after: Option<Duration>,
    ) -> Result<(), SessionError> {
        let wait_after = wait_after.unwrap_or(DEFAULT_WAIT_AFTER);
        if wait_after > MAX_TIMEOUT {
            return Err(SessionError::InvalidParameter("wait_after too long"));
        }
        if keys.len() > MAX_SEND_BYTES {
            return Err(SessionError::InvalidParameter("keys too long"));
        }
        if !self.session.is_connected() {
            return Err(SessionError::Disconnected);
        }
        let sent = match input_type {
            InputType::SingleKey => self.session.send(keys).await,
            InputType::AnyKey => self.session.send(" ").await,
            InputType::MultiKey => self.session.send(&format!("{keys}\r")).await,
        };
        sent.map_err(SessionError::Session)?;
        if !wait_after.is_zero() {
            tokio::time::sleep(wait_after).await;
        }
        Ok(())
    }
}
