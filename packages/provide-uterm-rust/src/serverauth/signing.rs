// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Webhook signatures and the replay cache.

use std::collections::{HashMap, VecDeque};

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::pycompat::strip;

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
/// Fails without a secret: an empty key authenticates nothing. The reference
/// lets the timestamp `nan` through the freshness check; here it must be a
/// finite number.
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
    if strip(secret).is_empty() || !is_fresh(timestamp, now) {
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

fn is_fresh(timestamp: &str, now: f64) -> bool {
    let read = strip(timestamp).parse::<f64>();
    read.is_ok_and(|at| (now - at).abs() <= WEBHOOK_SIGNATURE_MAX_AGE_S)
}

/// The response signatures seen within the freshness window. One seen twice is
/// a replay.
///
/// Bounded in time and number. Per process: a response replayed to another
/// node of a cluster is caught by the nonce binding instead.
#[derive(Debug)]
pub(super) struct ReplayCache {
    max_age_s: f64,
    max_entries: usize,
    seen: HashMap<String, f64>,
    order: VecDeque<String>,
}

impl ReplayCache {
    pub(super) fn new(max_age_s: f64, max_entries: usize) -> Self {
        Self {
            max_age_s,
            max_entries,
            seen: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Whether `signature` was already presented; it is recorded if not.
    pub(super) fn seen_or_record(&mut self, signature: &str, now: f64) -> bool {
        while let Some(oldest) = self.order.front() {
            let stale = self
                .seen
                .get(oldest)
                .is_none_or(|at| now - at > self.max_age_s);
            if !stale {
                break;
            }
            self.evict_oldest();
        }
        if self.seen.contains_key(signature) {
            return true;
        }
        self.seen.insert(signature.to_owned(), now);
        self.order.push_back(signature.to_owned());
        while self.order.len() > self.max_entries {
            self.evict_oldest();
        }
        false
    }

    fn evict_oldest(&mut self) {
        if let Some(oldest) = self.order.pop_front() {
            self.seen.remove(&oldest);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.seen.len()
    }
}
