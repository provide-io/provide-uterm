// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! However often a credential seems to begin, the text is read a few times
//! only. What counts is the time the thread has worked, not that on the clock.

#![cfg(all(test, unix))]

use std::time::Duration;

use provide_uterm::annotation::{mask_secrets, PatternDetector};
use provide_uterm::redaction::{default_rules, StreamRedactor};
use rustix::time::{clock_gettime, ClockId};

const KEY: &str = "-----BEGIN EC PRIVATE KEY-----\n"; // pragma: allowlist secret

#[allow(clippy::unwrap_used)] // Reason: a time that is none ends the test.
fn thread_s() -> f64 {
    let now = clock_gettime(ClockId::ThreadCPUTime);
    let worked = Duration::try_from(now).unwrap();
    worked.as_secs_f64()
}

fn takes_s(work: impl FnOnce()) -> f64 {
    let began = thread_s();
    work();
    thread_s() - began
}

/// `short` characters, and four times as many: that takes sixteen times as long
/// if every start reads all the rest.
fn is_linear(short: usize, begin: &str, again: &str, work: impl Fn(&str)) {
    let text = |chars: usize| begin.to_owned() + &again.repeat(chars / again.len());
    let (short, long) = (text(short), text(4 * short));
    // Time equal volumes of input in each sample. A single short run is
    // much more sensitive to scheduling noise than a long one. Alternate
    // their order and compare the median slope across adjacent pairs.
    let batch = || {
        takes_s(|| {
            for _ in 0..4 {
                work(&short);
            }
        })
    };
    let single = || takes_s(|| work(&long));
    let mut ratios: [f64; 5] = std::array::from_fn(|i| {
        let (short_s, long_s) = if i % 2 == 0 {
            (batch(), single())
        } else {
            let elapsed = single();
            (batch(), elapsed)
        };
        4.0 * long_s / short_s
    });
    ratios.sort_by(f64::total_cmp);
    assert!(ratios[2] < 8.0, "{begin:?} {again:?}: {ratios:?}");
}

#[test]
fn a_screen_is_redacted_in_linear_time() {
    let redactor = StreamRedactor::new(&default_rules()).unwrap();
    for again in [
        "eyJ-",
        "eyJ-a.",
        "eyJ-eyJ-eyJ-.eyJ-",
        KEY,
        "-----BEGIN ",
        "authorization: bearer ",
        "authorization:  ",
        "password=",
        "password =  ",
        "pwd:' ",
        "api_key=a-",
        "token=a-",
        "xoxb-1-1-", // pragma: allowlist secret
        "xoxb-1-",
        "ghp_a",
        "aws_secret_access_key = ",
    ] {
        is_linear(5_000, "", again, |text| drop(redactor.redact(text)));
    }
    is_linear(5_000, "token=", " ", |text| drop(redactor.redact(text)));
}

#[test]
fn a_screen_is_annotated_in_linear_time() {
    let detector = PatternDetector::default();
    for (begin, again) in [
        ("", "eyJ"),
        ("", "eyJ-"),
        ("", "eyJa.eyJ"),
        ("-----BEGIN", " "),
        ("-----BEGIN ", "PRIVATE KEY"),
        ("", KEY),
        ("", "curl "),
        ("", "wget "),
        ("", "://a:"),
        ("", "ssh a"),
        ("", "gh"),
        ("", "Bearer "),
        ("", " --user"),
        ("", "authorization "),
    ] {
        // The engine takes a slower way from some length on; this is past it.
        is_linear(100_000, begin, again, |text| {
            drop(detector.detect("read", text, 1));
            drop(mask_secrets(text));
        });
    }
}
