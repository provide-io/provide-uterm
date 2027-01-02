// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Webhook signatures and the replay cache.

use std::collections::{HashMap, VecDeque};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::pycompat::{parse_float, strip};

/// How far a signature's timestamp may be from now, either way, in seconds.
pub const WEBHOOK_SIGNATURE_MAX_AGE_S: f64 = 300.0;

/// How many response signatures are remembered at once.
pub(super) const REPLAY_CACHE_MAX_ENTRIES: usize = 4096;

const PREFIX: &str = "sha256=";

/// `sha256=<hex>`: the HMAC-SHA256 of `"{timestamp}.{body}"`.
///
/// The body can hold a `.`, so a timestamp and body split differently can
/// sign alike; [`verify_webhook_signature`] closes that by reading the
/// timestamp as a number.
#[must_use]
pub fn build_webhook_signature(secret: &str, body: &[u8], timestamp: &str) -> String {
    format!("{PREFIX}{}", digest(secret, body, timestamp))
}

fn digest(secret: &str, body: &[u8], timestamp: &str) -> String {
    // HMAC takes a key of any length, so the error arm is never taken; the
    // empty digest matches nothing.
    Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_or_else(
        |_| String::new(),
        |mut mac| {
            mac.update(timestamp.as_bytes());
            mac.update(b".");
            mac.update(body);
            hex::encode(mac.finalize().into_bytes())
        },
    )
}

/// Whether `signature` signs `body` at `timestamp`, and that is recent.
///
/// Fails without a secret: an empty key authenticates nothing. The timestamp
/// must be a finite number: no comparison with `nan` would find it stale.
#[must_use]
pub fn verify_webhook_signature(
    secret: &str,
    body: &[u8],
    signature: Option<&str>,
    timestamp: Option<&str>,
    now: f64,
) -> bool {
    let (Some(signature), Some(timestamp)) = (signature, timestamp) else {
        return false;
    };
    if strip(secret).is_empty() || fresh(timestamp, now).is_none() {
        return false;
    }
    let supplied = strip(signature);
    let supplied = match supplied.split_at_checked(PREFIX.len()) {
        Some((prefix, rest)) if prefix.eq_ignore_ascii_case(PREFIX) => strip(rest),
        _ => supplied,
    };
    let expected = digest(secret, body, timestamp);
    !supplied.is_empty() && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()))
}

/// The time in `timestamp`, if a signature made then verifies `now`.
fn fresh(timestamp: &str, now: f64) -> Option<f64> {
    let at = parse_float(timestamp)?;
    ((now - at).abs() <= WEBHOOK_SIGNATURE_MAX_AGE_S).then_some(at)
}

/// The response signatures seen, each for as long as it verifies. One seen
/// twice is a replay.
///
/// A signature may be dated ahead of this clock, and then it verifies until
/// the maximum age after its date, not after it was first seen.
///
/// Bounded in time and number. Per process: a response replayed to another
/// node of a cluster is caught by the nonce binding instead.
#[derive(Debug)]
pub(super) struct ReplayCache {
    max_entries: usize,
    /// When each was signed, or first seen if that is later.
    seen: HashMap<String, f64>,
    order: VecDeque<String>,
}

impl ReplayCache {
    pub(super) fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            seen: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Whether `signature` was already presented; it is recorded if not.
    /// `timestamp` is what came with it. One that cannot verify, which matters
    /// only where no signature is required, counts for nothing.
    pub(super) fn seen_or_record(
        &mut self,
        signature: &str,
        timestamp: Option<&str>,
        now: f64,
    ) -> bool {
        self.seen
            .retain(|_, at| now - *at <= WEBHOOK_SIGNATURE_MAX_AGE_S);
        self.order.retain(|kept| self.seen.contains_key(kept));
        if self.seen.contains_key(signature) {
            return true;
        }
        let signed = timestamp.and_then(|timestamp| fresh(timestamp, now));
        let at = signed.map_or(now, |signed| signed.max(now));
        self.seen.insert(signature.to_owned(), at);
        self.order.push_back(signature.to_owned());
        while self.order.len() > self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
        false
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        assert_eq!(self.seen.len(), self.order.len());
        self.seen.len()
    }
}
