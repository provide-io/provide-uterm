// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Go `ratelimit_test.go`, the shared `CPython` bucket corpus, the pattern
//! safety corpus and token-math properties.

#![allow(clippy::float_cmp)] // exact values: the reference arithmetic is what is pinned
#![allow(clippy::unwrap_used)] // test helpers assert by panicking

use std::sync::Arc;

use proptest::prelude::*;
use provide_uterm::hub::{
    new_real_clock, validate_pattern_safety, ManualClock, RateError, TokenBucket, MIN_RATE_PER_SEC,
};
use serde_json::Value;

const BUCKETS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/ratelimit_golden.json"
));
const PATTERNS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/pattern_safety_golden.json"
));

fn bucket(rate: f64, burst: Option<f64>) -> (Arc<ManualClock>, TokenBucket) {
    let clock = Arc::new(ManualClock::new(0.0));
    clock.set_monotonic(100.0);
    let bucket = TokenBucket::new(rate, burst, clock.clone()).unwrap();
    (clock, bucket)
}

#[test]
fn golden_buckets() {
    let golden: Value = serde_json::from_str(BUCKETS).unwrap();
    let cases = golden["buckets"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let (clock, mut b) = bucket(case["rate"].as_f64().unwrap(), case["burst"].as_f64());
        let mut now = 100.0;
        let mut got = Vec::new();
        for step in case["script"].as_array().unwrap() {
            now += step[0].as_f64().unwrap();
            clock.set_monotonic(now);
            for _ in 0..step[1].as_u64().unwrap() {
                got.push(Value::Bool(b.allow()));
            }
        }
        assert_eq!(Value::Array(got), case["verdicts"], "{}", case["name"]);
    }
}

#[test]
fn golden_pattern_safety() {
    let golden: Value = serde_json::from_str(PATTERNS).unwrap();
    let cases = golden["patterns"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let got = validate_pattern_safety(case["pattern"].as_str().unwrap());
        assert_eq!(Value::Bool(got.is_ok()), case["safe"], "{}", case["name"]);
        if let Err(err) = got {
            assert_eq!(
                err.to_string(),
                case["error"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
    }
}

#[test]
fn below_floor_admits_nothing_ever() {
    assert_eq!(MIN_RATE_PER_SEC, 1.0);
    for rate in [0.1, 0.5, 0.99] {
        let (clock, mut b) = bucket(rate, None);
        for elapsed in [0.0, 1.0, 10.0, 3600.0, 86400.0] {
            clock.set_monotonic(100.0 + elapsed);
            assert!(!b.allow());
        }
    }
    assert!(bucket(MIN_RATE_PER_SEC, None).1.allow());
}

#[test]
fn consumes_burst_refills_and_honours_explicit_burst() {
    let (clock, mut b) = bucket(5.0, None);
    assert!((0..5).all(|_| b.allow()));
    assert!(!b.allow());
    clock.set_monotonic(101.0);
    assert!(b.allow());
    let (_, mut b) = bucket(5.0, Some(2.0));
    assert!(b.allow() && b.allow() && !b.allow());
    assert_eq!((b.rate(), b.burst()), (5.0, 2.0));
    assert!(format!("{b:?}").contains("burst"));
    assert!(TokenBucket::new(3.0, None, new_real_clock())
        .unwrap()
        .allow());
}

#[test]
fn invalid_parameters() {
    let clock = new_real_clock();
    for bad in [f64::NAN, f64::INFINITY, -1.0] {
        assert!(TokenBucket::new(bad, None, clock.clone()).is_err());
        assert!(TokenBucket::new(1.0, Some(bad), clock.clone()).is_err());
    }
    assert_eq!(
        TokenBucket::new(-1.0, None, clock).unwrap_err(),
        RateError::Negative {
            name: "rate_per_sec",
            value: -1.0
        }
    );
}

#[test]
fn hostile_clock_readings() {
    let (clock, mut b) = bucket(5.0, None);
    assert!((0..5).all(|_| b.allow()));
    for now in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -f64::MAX, 100.0] {
        clock.set_monotonic(now);
        assert!(!b.allow());
        assert!((0.0..=5.0).contains(&b.tokens()));
    }
    let (clock, mut b) = bucket(0.0, Some(1.0));
    clock.set_monotonic(-f64::MAX);
    assert!(b.allow());
    clock.set_monotonic(f64::MAX);
    assert!(!b.allow());
}

proptest! {
    #[test]
    fn balance_stays_within_bounds(
        rate in 0.0..1e12f64,
        burst in 0.0..1000.0f64,
        times in prop::collection::vec(prop::num::f64::ANY, 0..50),
    ) {
        let (clock, mut b) = bucket(rate, Some(burst));
        for t in times {
            clock.set_monotonic(t);
            b.allow();
            prop_assert!(b.tokens() >= 0.0 && b.tokens() <= burst);
        }
    }

    /// Waiting longer never leaves fewer tokens.
    #[test]
    fn refill_is_monotone(rate in 0.0..1000.0f64, a in 0.0..1e6f64, extra in 0.0..1e6f64) {
        let after = |wait: f64| {
            let (clock, mut b) = bucket(rate, Some(10.0));
            while b.allow() {}
            clock.set_monotonic(100.0 + wait);
            let admitted = b.allow();
            b.tokens() + f64::from(u8::from(admitted))
        };
        prop_assert!(after(a + extra) >= after(a));
    }

    #[test]
    fn pattern_validator_is_total(pattern in "\\PC{0,200}") {
        let _ = validate_pattern_safety(&pattern);
    }
}
