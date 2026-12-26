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

/// The least of three times.
fn takes_s(work: impl Fn()) -> f64 {
    let once = || {
        let began = thread_s();
        work();
        thread_s() - began
    };
    (0..3).map(|_| once()).fold(f64::INFINITY, f64::min)
}

/// `short` characters, and four times as many: that takes sixteen times as long
/// if every start reads all the rest.
fn is_linear(short: usize, begin: &str, again: &str, work: impl Fn(&str)) {
    let text = |chars: usize| begin.to_owned() + &again.repeat(chars / again.len());
    let (short, long) = (text(short), text(4 * short));
    let (short_s, long_s) = (takes_s(|| work(&short)), takes_s(|| work(&long)));
    assert!(
        long_s < 8.0 * short_s,
        "{begin:?} {again:?}: {short_s} {long_s}"
    );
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
