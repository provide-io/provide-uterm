// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pausing a request until the browser decides. Port of
//! `provide.uterm.tunnel.intercept`.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::{alphabet, Engine as _};
use serde_json::{Map, Value};
use tokio::sync::oneshot;

use crate::pycompat::str_value;

/// Headers an operator's browser may not inject into a forwarded request:
/// hop-by-hop, framing (request smuggling) and identity (impersonation).
/// Matched without regard to case.
pub const DENYLISTED_HEADERS: [&str; 17] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-length",
    "host",
    "authorization",
    "cookie",
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
];

/// Most requests a gate holds at once; beyond it the timeout action applies
/// immediately.
pub const MAX_PENDING: usize = 1024;
/// Longest a request is held.
const MAX_TIMEOUT_S: f64 = 86_400.0;

/// `base64.b64decode(..., validate=True)`: canonical padding, any trailing bits.
const B64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// What to do with a paused request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Action {
    /// Send it on unchanged.
    #[default]
    Forward,
    /// Refuse it.
    Drop,
    /// Send it on with the operator's headers or body.
    Modify,
}

impl Action {
    /// The action named; anything unknown forwards.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "drop" => Self::Drop,
            "modify" => Self::Modify,
            _ => Self::Forward,
        }
    }

    /// The wire name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Drop => "drop",
            Self::Modify => "modify",
        }
    }
}

/// The browser's decision for a paused request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    /// What to do.
    pub action: Action,
    /// Replacement headers, already sanitised; only for [`Action::Modify`].
    pub headers: Option<BTreeMap<String, String>>,
    /// Replacement body; only for [`Action::Modify`].
    pub body: Option<Vec<u8>>,
}

impl From<Action> for Decision {
    fn from(action: Action) -> Self {
        Self {
            action,
            ..Self::default()
        }
    }
}

/// Splits an operator's headers into the allowed ones and the sorted names of
/// those dropped.
#[must_use]
pub fn sanitize_headers<I>(raw: I) -> (BTreeMap<String, String>, Vec<String>)
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut cleaned = BTreeMap::new();
    let mut dropped = Vec::new();
    for (name, value) in raw {
        if DENYLISTED_HEADERS.contains(&name.to_lowercase().as_str()) {
            dropped.push(name);
        } else {
            cleaned.insert(name, value);
        }
    }
    dropped.sort();
    (cleaned, dropped)
}

fn warn(message: &str) {
    provide_telemetry::get_logger(Some("uterm.tunnelclient")).warn(message);
}

pub(super) fn parse_action_headers(raw: &Map<String, Value>) -> BTreeMap<String, String> {
    let (cleaned, dropped) = sanitize_headers(raw.iter().map(|(k, v)| (k.clone(), str_value(v))));
    if !dropped.is_empty() {
        warn(&format!(
            "intercept_headers_denylisted count={}",
            dropped.len()
        ));
    }
    cleaned
}

/// Converts decision fields after validation. For untrusted frames use
/// [`super::decode_action_message`] first. An unknown action forwards; headers are
/// sanitised; a body that is not base64 is ignored.
#[must_use]
pub fn parse_action_message(msg: &Map<String, Value>) -> Decision {
    let action = msg
        .get("action")
        .and_then(Value::as_str)
        .map_or(Action::Forward, Action::from_name);
    let mut decision = Decision::from(action);
    if action != Action::Modify {
        return decision;
    }
    if let Some(Value::Object(raw)) = msg.get("headers") {
        decision.headers = Some(parse_action_headers(raw));
    }
    if let Some(encoded) = msg.get("body_b64").and_then(Value::as_str) {
        match B64.decode(encoded) {
            Ok(body) => decision.body = Some(body),
            Err(_) => warn("intercept_invalid_body_b64"),
        }
    }
    decision
}

type Waiting = HashMap<String, (u64, oneshot::Sender<Decision>)>;

/// The requests waiting for a browser decision, and the two inspection
/// switches.
#[derive(Debug)]
pub struct InterceptGate {
    enabled: AtomicBool,
    inspect_enabled: AtomicBool,
    timeout_s: f64,
    timeout_action: Action,
    pending: Mutex<Waiting>,
    sequence: AtomicU64,
}

/// A registered request, not yet decided. Dropping it withdraws it.
#[derive(Debug)]
pub struct PendingDecision<'a> {
    gate: &'a InterceptGate,
    rid: String,
    sequence: u64,
    receiver: Option<oneshot::Receiver<Decision>>,
}

impl PendingDecision<'_> {
    /// Waits for the decision, the gate's timeout or `cancel`; the last two
    /// give the timeout action.
    pub async fn wait_or(mut self, cancel: impl Future<Output = ()>) -> Decision {
        let fallback = Decision::from(self.gate.timeout_action);
        let Some(receiver) = self.receiver.take() else {
            return fallback;
        };
        let limit = Duration::from_secs_f64(self.gate.timeout_s);
        tokio::select! {
            decided = tokio::time::timeout(limit, receiver) => match decided {
                Ok(Ok(decision)) => decision,
                _ => fallback,
            },
            () = cancel => fallback,
        }
    }

    /// Waits for the decision or the gate's timeout.
    pub async fn wait(self) -> Decision {
        self.wait_or(std::future::pending()).await
    }
}

impl Drop for PendingDecision<'_> {
    fn drop(&mut self) {
        let mut pending = self.gate.pending();
        if pending.get(&self.rid).is_some_and(|w| w.0 == self.sequence) {
            pending.remove(&self.rid);
        }
    }
}

impl InterceptGate {
    /// A gate with inspection on and interception off. The timeout is held to
    /// between one second and a day; a timeout action other than `drop`
    /// forwards.
    #[must_use]
    pub fn new(timeout_s: f64, timeout_action: &str) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            inspect_enabled: AtomicBool::new(true),
            // `clamp` would pass NaN through; the reference floors it.
            timeout_s: if timeout_s.is_nan() {
                1.0
            } else {
                timeout_s.clamp(1.0, MAX_TIMEOUT_S)
            },
            timeout_action: if timeout_action == "drop" {
                Action::Drop
            } else {
                Action::Forward
            },
            pending: Mutex::new(HashMap::new()),
            sequence: AtomicU64::new(0),
        }
    }

    fn pending(&self) -> MutexGuard<'_, Waiting> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Seconds a request is held.
    #[must_use]
    pub fn timeout_s(&self) -> f64 {
        self.timeout_s
    }

    /// What happens to a request nobody decides.
    #[must_use]
    pub fn timeout_action(&self) -> Action {
        self.timeout_action
    }

    /// Whether requests are paused before forwarding.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// Turns pausing on or off.
    pub fn set_enabled(&self, value: bool) {
        self.enabled.store(value, Ordering::SeqCst);
    }

    /// Whether inspection events are emitted.
    #[must_use]
    pub fn inspect_enabled(&self) -> bool {
        self.inspect_enabled.load(Ordering::SeqCst)
    }

    /// Turns inspection on or off.
    pub fn set_inspect_enabled(&self, value: bool) {
        self.inspect_enabled.store(value, Ordering::SeqCst);
    }

    /// Requests awaiting a decision.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending().len()
    }

    /// Registers `rid` now, so a decision that arrives before the caller
    /// starts waiting is not lost.
    #[must_use]
    pub fn register(&self, rid: &str) -> PendingDecision<'_> {
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst);
        let mut pending = self.pending();
        let receiver = (pending.len() < MAX_PENDING).then(|| {
            let (sender, receiver) = oneshot::channel();
            pending.insert(rid.to_owned(), (sequence, sender));
            receiver
        });
        PendingDecision {
            gate: self,
            rid: rid.to_owned(),
            sequence,
            receiver,
        }
    }

    /// Registers `rid` and waits for its decision.
    pub async fn await_decision(&self, rid: &str) -> Decision {
        self.register(rid).wait().await
    }

    /// Delivers a decision; `false` if nothing was waiting for it.
    pub fn resolve(&self, rid: &str, decision: Decision) -> bool {
        let waiting = self.pending().remove(rid);
        waiting.is_some_and(|(_, sender)| sender.send(decision).is_ok())
    }

    /// Releases every waiting request with `action`; returns how many.
    pub fn cancel_all(&self, action: Action) -> usize {
        let waiting: Vec<_> = self.pending().drain().collect();
        let mut released = 0;
        for (_, (_, sender)) in waiting {
            if sender.send(Decision::from(action)).is_ok() {
                released += 1;
            }
        }
        released
    }
}
