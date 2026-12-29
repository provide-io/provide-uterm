// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a recorder makes of the screens and output of a session: which match is
//! annotated, and when the session's own screen is recorded.

#![allow(clippy::expect_used)]

mod cli_recording_support;

use std::sync::atomic::{AtomicUsize, Ordering};

use cli_recording_support::*;
use provide_uterm::bridge::Observer;
use provide_uterm::serverconfig::{ControlChannelMode, RecordingConfig};
use serde_json::{json, Value};

#[tokio::test]
async fn numbering_outlives_a_recording_and_what_was_matched_does_not() {
    let rig = Rig::new(config(), true);
    for _ in 0..2 {
        rig.recorder.attempt_started();
        rig.screen("$ sudo ls");
        rig.screen("$ sudo ls");
        // Half a sequence, which the next recording must not begin with.
        rig.term("\u{1b}[1");
        rig.recorder.attempt_ended(None);
    }
    rig.recorder.attempt_started();
    rig.term("msudo");
    let entries = rig.end().await;
    let spans: Vec<&Value> = entries
        .iter()
        .filter(|e| e["event"] == "annotation")
        .map(|e| &e["data"]["span"]["from_seq"])
        .collect();
    assert_eq!(spans, [1, 3]);
}

#[tokio::test]
async fn a_match_is_recorded_once_a_screen_or_chunk_new_to_it() {
    // `s` is a screen, `t` output.
    type Case = (&'static str, &'static [(&'static str, &'static str)], usize);
    let sudo = "sudo command detected: sudo";
    let cases: [Case; 7] = [
        (
            "the same screen again",
            &[("s", "$ sudo a"), ("s", "$ sudo a")],
            1,
        ),
        (
            "typed twice",
            &[("t", "$ sudo a\r\n"), ("t", "$ sudo a\r\n")],
            2,
        ),
        (
            "output, then its screen",
            &[("t", "$ sudo a\r\n"), ("s", "$ sudo a")],
            1,
        ),
        (
            "a screen, then its output",
            &[("s", "$ sudo a"), ("t", "$ sudo a\r\n")],
            1,
        ),
        (
            "and typed once more",
            &[
                ("s", "$ sudo a"),
                ("t", "$ sudo a\r\n"),
                ("t", "$ sudo a\r\n"),
            ],
            2,
        ),
        (
            "unrelated output between",
            &[("s", "$ sudo a"), ("t", "zzz"), ("t", "$ sudo a\r\n")],
            2,
        ),
        (
            "an empty chunk between",
            &[("s", "$ sudo a"), ("t", ""), ("t", "$ sudo a\r\n")],
            1,
        ),
    ];
    for (name, steps, want) in cases {
        let rig = Rig::started(config(), true);
        for (kind, text) in steps {
            if *kind == "s" {
                rig.screen(text);
            } else {
                rig.term(text);
            }
        }
        assert_eq!(found(&rig.end().await), vec![sudo; want], "{name}");
    }
}

#[tokio::test]
async fn more_matches_than_are_remembered_are_all_recorded() {
    let rig = Rig::started(config(), true);
    // Credentials of one rule are told apart, however many there are.
    for n in 0..1_100 {
        rig.screen(&format!("AKIA{n:0>12}"));
    }
    // Past what is remembered one is recorded again rather than not at all.
    rig.screen("AKIA000000000000");
    assert_eq!(found(&rig.end().await).len(), 1_101);
}

fn screens() -> RecordingConfig {
    RecordingConfig {
        screen_interval_s: 2.0,
        ..config()
    }
}

#[tokio::test]
async fn a_settled_screen_is_recorded_without_wire_or_annotations() {
    let config = RecordingConfig {
        control_channel_mode: ControlChannelMode::Wire,
        ..screens()
    };
    let rig = Rig::started(config, true);
    assert!(rig.recorder.records_screens());
    rig.tick(1.0, "nothing was sent");
    rig.term("$ x");
    rig.tick(1.1, "too soon");
    rig.tick(1.25, "sudo Password: ");
    rig.input("hunter2");
    rig.term("y");
    rig.tick(3.0, "an interval has not passed");
    rig.tick(3.25, "sudo Password: ");
    rig.tick(9.0, "nothing is owed");
    // What a viewer was sent counts.
    rig.term("z");
    rig.screen("viewed");
    rig.tick(20.0, "nothing is owed");
    rig.term("z");
    rig.tick(22.0, "last");
    let entries = rig.end().await;
    assert_eq!(
        data_of(&entries, "read", "screen"),
        ["sudo Password: ", "viewed", "last"]
    );
    // The prompt is noticed on it all the same.
    assert_eq!(data_of(&entries, "send", "keys"), ["***"]);
    assert_eq!(found(&entries).len(), 0);
    assert_eq!(data_of(&entries, "wire_send", "text").len(), 5);
}

#[tokio::test]
async fn output_sent_while_a_screen_is_drawn_is_owed_another() {
    let rig = Rig::started(screens(), false);
    rig.term("a");
    rig.clock.set_monotonic(1.0);
    let draw = || {
        rig.term("b");
        Some(object(&json!({"type": "snapshot", "screen": "a"})))
    };
    rig.recorder.record_settled_screen(&draw).expect("settled");
    rig.tick(3.0, "ab");
    // And a viewer's screen in between makes the one drawn redundant.
    rig.term("c");
    rig.clock.set_monotonic(6.0);
    let draw = || {
        rig.screen("abc");
        Some(object(&json!({"type": "snapshot", "screen": "stale"})))
    };
    rig.recorder.record_settled_screen(&draw).expect("settled");
    let entries = rig.end().await;
    assert_eq!(data_of(&entries, "read", "screen"), ["a", "ab", "abc"]);
}

#[tokio::test]
async fn no_screen_is_drawn_unless_asked_for_and_recorded() {
    let drawn = AtomicUsize::new(0);
    let draw = || {
        drawn.fetch_add(1, Ordering::SeqCst);
        None
    };
    let off = Rig::started(config(), false);
    let unrecorded = Rig::new(screens(), false);
    unrecorded.recorder.set_enabled(false);
    unrecorded.recorder.attempt_started();
    for rig in [&off, &unrecorded] {
        assert!(!rig.recorder.records_screens());
        rig.term("x");
        rig.clock.set_monotonic(100.0);
        rig.recorder.record_settled_screen(&draw).expect("settled");
    }
    assert_eq!(drawn.load(Ordering::SeqCst), 0);
    let on = Rig::started(screens(), false);
    on.term("x");
    on.clock.set_monotonic(100.0);
    // A session that has no screen is asked again.
    on.recorder.record_settled_screen(&draw).expect("settled");
    on.recorder.record_settled_screen(&draw).expect("settled");
    assert_eq!(drawn.load(Ordering::SeqCst), 2);
}
