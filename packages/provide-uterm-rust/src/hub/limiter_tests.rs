// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `limiter_test.go` plus the limiter records of the shared `CPython` corpus.

#![allow(clippy::float_cmp)] // exact values: the reference arithmetic is what is pinned
#![allow(clippy::unwrap_used)] // test helpers assert by panicking

use std::sync::{Arc, MutexGuard};

use serde_json::Value;

use super::*;
use crate::hub::{new_real_clock, Clock, ManualClock};

const GOLDEN: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/ratelimit_golden.json"
));

fn clock() -> (Arc<ManualClock>, SharedClock) {
    let c = Arc::new(ManualClock::new(0.0));
    (c.clone(), c)
}

fn limiter(acquire: f64, send: f64, c: &SharedClock) -> RateLimiter {
    RateLimiter::new(acquire, send, c.clone()).unwrap()
}

fn acq(l: &RateLimiter) -> MutexGuard<'_, Policy> {
    l.acquire.lock().unwrap()
}

fn snd(l: &RateLimiter) -> MutexGuard<'_, Policy> {
    l.send.lock().unwrap()
}

/// Empties a bucket and freezes its refill mark into the future.
fn drain(b: &mut TokenBucket, clk: &ManualClock) {
    b.tokens = 0.0;
    b.last_refill = clk.monotonic() + 3600.0;
}

fn bucket<'a>(l: &'a mut LruBuckets, key: &str) -> &'a mut TokenBucket {
    &mut l.entries.get_mut(key).unwrap().1
}

fn seed(l: &mut LruBuckets, n: usize, rate: f64, c: &SharedClock) {
    for i in 0..n {
        l.set(
            &format!("c{i}"),
            TokenBucket::new(rate, None, c.clone()).unwrap(),
        );
    }
}

fn has(l: &LruBuckets, key: &str) -> bool {
    l.entries.contains_key(key)
}

#[test]
fn init_clamps_and_preserves_rates() {
    let (_, c) = clock();
    let l = limiter(0.0, -5.0, &c);
    assert_eq!(
        (l.acquire_rate(), l.send_rate()),
        (MIN_RATE_PER_SEC, MIN_RATE_PER_SEC)
    );
    let l = limiter(MIN_RATE_PER_SEC / 2.0, MIN_RATE_PER_SEC / 2.0, &c);
    assert_eq!((l.acquire_rate(), l.send_rate()), (1.0, 1.0));
    let l = limiter(5.0, 20.0, &c);
    assert_eq!((l.acquire_rate(), l.send_rate()), (5.0, 20.0));
    assert!(acq(&l).per_client.entries.is_empty());
    assert!(snd(&l).per_client.entries.is_empty());
    assert!(format!("{l:?}").contains("acquire_rate"));
}

#[test]
fn non_finite_rates_are_rejected() {
    let (_, c) = clock();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(RateLimiter::new(bad, 1.0, c.clone()).is_err());
        assert!(RateLimiter::new(1.0, bad, c.clone()).is_err());
    }
}

#[test]
fn per_client_isolation_and_global_denial() {
    let (clk, c) = clock();
    let l = limiter(5.0, 20.0, &c);
    assert!(l.allow_rest_acquire("a"));
    assert!(l.allow_rest_send("a"));
    assert!(has(&acq(&l).per_client, "a"));
    assert!(has(&snd(&l).per_client, "a"));
    drain(bucket(&mut acq(&l).per_client, "a"), &clk);
    drain(bucket(&mut snd(&l).per_client, "a"), &clk);
    assert!(!l.allow_rest_acquire("a"));
    assert!(!l.allow_rest_send("a"));
    assert!(l.allow_rest_acquire("b"));
    assert!(l.allow_rest_send("b"));
    drain(&mut acq(&l).global, &clk);
    drain(&mut snd(&l).global, &clk);
    assert!(!l.allow_rest_acquire("d"));
    assert!(!l.allow_rest_send("d"));
}

#[test]
fn per_client_denial_leaves_global_untouched() {
    let (clk, c) = clock();
    let l = limiter(5.0, 20.0, &c);
    for (policy, rate) in [(&l.acquire, 5.0), (&l.send, 20.0)] {
        let mut pre = TokenBucket::new(rate, None, c.clone()).unwrap();
        drain(&mut pre, &clk);
        policy.lock().unwrap().per_client.set("a", pre);
    }
    assert!(!l.allow_rest_acquire("a"));
    assert!(!l.allow_rest_send("a"));
    assert_eq!(acq(&l).global.tokens(), 5.0);
    assert_eq!(snd(&l).global.tokens(), 20.0);
}

#[test]
fn eviction_at_cap_drops_oldest_half() {
    let (_, c) = clock();
    let l = limiter(5.0, 20.0, &c);
    let expected = REST_CLIENT_CACHE_MAX - REST_CLIENT_EVICT_COUNT + 1;
    seed(&mut acq(&l).per_client, REST_CLIENT_CACHE_MAX, 5.0, &c);
    seed(&mut snd(&l).per_client, REST_CLIENT_CACHE_MAX, 20.0, &c);
    l.allow_rest_acquire("new");
    l.allow_rest_send("new");
    for p in [acq(&l), snd(&l)] {
        assert_eq!(p.per_client.entries.len(), expected);
        assert_eq!(p.per_client.order.len(), expected);
        assert!(has(&p.per_client, "new"));
        assert!(!has(&p.per_client, "c0"));
        assert!(has(
            &p.per_client,
            &format!("c{}", REST_CLIENT_CACHE_MAX - 1)
        ));
    }
}

#[test]
fn touching_an_existing_client_never_resets_it() {
    let (clk, c) = clock();
    let l = limiter(5.0, 20.0, &c);
    seed(&mut acq(&l).per_client, REST_CLIENT_CACHE_MAX, 5.0, &c);
    drain(bucket(&mut acq(&l).per_client, "c0"), &clk);
    assert!(!l.allow_rest_acquire("c0"));
    assert!(bucket(&mut acq(&l).per_client, "c0").tokens() < 1.0);
}

#[test]
fn access_moves_client_to_newest() {
    let (_, c) = clock();
    let l = limiter(5.0, 20.0, &c);
    seed(&mut acq(&l).per_client, REST_CLIENT_CACHE_MAX, 5.0, &c);
    l.allow_rest_acquire("c0");
    l.allow_rest_acquire("new");
    let p = acq(&l);
    assert!(has(&p.per_client, "c0") && has(&p.per_client, "new"));
    assert!(!has(&p.per_client, "c1"));
}

#[test]
fn evict_if_full_boundaries_and_replacement() {
    let (_, c) = clock();
    let mut lb = LruBuckets::new(REST_CLIENT_CACHE_MAX, REST_CLIENT_EVICT_COUNT);
    seed(&mut lb, REST_CLIENT_CACHE_MAX, 5.0, &c);
    lb.evict_if_full();
    assert_eq!(lb.entries.len(), REST_CLIENT_CACHE_MAX);
    lb.set("extra", TokenBucket::new(5.0, None, c.clone()).unwrap());
    lb.evict_if_full();
    assert_eq!(
        lb.entries.len(),
        REST_CLIENT_CACHE_MAX + 1 - REST_CLIENT_EVICT_COUNT
    );
    assert!(!has(&lb, "c0"));
    assert!(has(&lb, &format!("c{REST_CLIENT_EVICT_COUNT}")));

    let mut lb = LruBuckets::new(8, 4);
    lb.set("x", TokenBucket::new(5.0, None, c.clone()).unwrap());
    lb.set("x", TokenBucket::new(7.0, None, c.clone()).unwrap());
    assert_eq!((lb.entries.len(), lb.order.len()), (1, 1));
    assert_eq!(bucket(&mut lb, "x").rate(), 7.0);
}

#[test]
fn real_clock_limiter_admits() {
    assert!(limiter(5.0, 20.0, &new_real_clock()).allow_rest_acquire("x"));
}

fn verdicts(value: &Value) -> Vec<bool> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_bool().unwrap())
        .collect()
}

fn count(record: &Value, key: &str) -> usize {
    usize::try_from(record[key].as_u64().unwrap()).unwrap()
}

#[test]
fn golden_limiter_composition() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let want = &golden["limiter"];
    let (_, c) = clock();
    let big = || TokenBucket::new(1000.0, None, c.clone()).unwrap();

    let l = limiter(2.0, 2.0, &c);
    acq(&l).global = big();
    snd(&l).global = big();
    let run = |id: &str| (0..4).map(|_| l.allow_rest_acquire(id)).collect::<Vec<_>>();
    assert_eq!(run("c1"), verdicts(&want["per_client"]));
    assert_eq!(run("c2"), verdicts(&want["other_client"]));
    let send: Vec<bool> = (0..4).map(|_| l.allow_rest_send("c1")).collect();
    assert_eq!(send, verdicts(&want["send"]));

    let l = limiter(1000.0, 1000.0, &c);
    acq(&l).global = TokenBucket::new(2.0, None, c.clone()).unwrap();
    let got: Vec<bool> = (0..4)
        .map(|i| l.allow_rest_acquire(&format!("c{i}")))
        .collect();
    assert_eq!(got, verdicts(&want["global_verdicts"]));

    let l = limiter(1.0, 1.0, &c);
    acq(&l).global = big();
    l.allow_rest_acquire("c1");
    l.allow_rest_acquire("c1");
    assert_eq!(
        Value::Bool(acq(&l).global.tokens() >= 999.0),
        want["global_untouched_by_denial"]
    );
}

#[test]
fn golden_eviction() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let (_, c) = clock();
    for name in ["eviction", "eviction_small"] {
        let want = &golden[name];
        let max = count(want, "cache_max");
        let l = limiter(1000.0, 1000.0, &c);
        acq(&l).per_client = LruBuckets::new(max, count(want, "evict_count"));
        for i in 0..max {
            l.allow_rest_acquire(&format!("c{i}"));
        }
        assert_eq!(acq(&l).per_client.entries.len(), count(want, "size_at_cap"));
        l.allow_rest_acquire("overflow");
        let p = acq(&l);
        assert_eq!(
            p.per_client.entries.len(),
            count(want, "size_after_overflow")
        );
        assert_eq!(
            Value::Bool(has(&p.per_client, "overflow")),
            want["overflow_client_kept"]
        );
        assert_eq!(
            Value::Bool(!has(&p.per_client, "c0")),
            want["oldest_evicted"]
        );
        let newest = format!("c{}", max - 1);
        assert_eq!(
            Value::Bool(has(&p.per_client, &newest)),
            want["newest_kept"]
        );
    }
}

#[test]
fn golden_self_reset() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let want = &golden["self_reset"];
    let (_, c) = clock();
    let l = limiter(1.0, 1.0, &c);
    acq(&l).global = TokenBucket::new(1000.0, None, c.clone()).unwrap();
    assert_eq!(Value::Bool(l.allow_rest_acquire("victim")), want["first"]);
    assert_eq!(Value::Bool(l.allow_rest_acquire("victim")), want["second"]);
    for i in 0..=REST_CLIENT_CACHE_MAX {
        l.allow_rest_acquire(&format!("noise{i}"));
    }
    assert_eq!(
        Value::Bool(l.allow_rest_acquire("victim")),
        want["after_churn"]
    );
}
