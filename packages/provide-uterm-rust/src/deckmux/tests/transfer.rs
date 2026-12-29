// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::json;

use crate::deckmux::{
    DeckMuxError, QueueMode, TransferManager, TransferReason, MAX_QUEUED_USERS, MAX_QUEUE_LENGTH,
};

fn manager(idle: f64) -> TransferManager {
    TransferManager::new(idle, QueueMode::Display).expect("finite")
}

fn queued() -> Vec<String> {
    vec!["u2".to_owned()]
}

// Exact values are the contract: both sides round the same binary value.
#[allow(clippy::float_cmp)]
#[test]
fn properties() {
    assert!(manager(30.0).auto_transfer_enabled());
    assert!(!manager(0.0).auto_transfer_enabled());
    assert!(!manager(-1.0).auto_transfer_enabled());
    assert_eq!(manager(30.0).queue_mode(), QueueMode::Display);
    assert_eq!(
        TransferManager::new(30.0, QueueMode::Replay)
            .expect("finite")
            .queue_mode(),
        QueueMode::Replay
    );
    assert_eq!(manager(30.0).auto_idle_s(), 30.0);
    assert!(!manager(30.0).warning_sent());
}

#[test]
fn queue_and_overflow() {
    let tm = manager(30.0);
    assert_eq!(tm.queue_keystroke("u1", "l"), "l");
    assert_eq!(tm.queue_keystroke("u1", "s\r"), "ls↵");

    let tm = manager(30.0);
    tm.queue_keystroke("u1", &format!("z{}", "é".repeat(MAX_QUEUE_LENGTH + 50)));
    assert_eq!(tm.flush_queue("u1"), "é".repeat(MAX_QUEUE_LENGTH));
    tm.queue_keystroke("u1", &"a".repeat(MAX_QUEUE_LENGTH));
    assert_eq!(tm.flush_queue("u1").len(), MAX_QUEUE_LENGTH);
}

#[test]
fn flush_clear_display() {
    let tm = manager(30.0);
    tm.queue_keystroke("u1", "hello");
    assert_eq!(tm.flush_queue("u1"), "hello");
    assert_eq!(tm.flush_queue("u1"), "");
    tm.queue_keystroke("u1", "hello");
    tm.clear_queue("u1");
    assert_eq!(tm.get_queue_display("u1"), "");
    tm.clear_queue("nonexistent");
    tm.queue_keystroke("u2", "ls\r");
    assert_eq!(tm.get_queue_display("u2"), "ls↵");
}

#[test]
fn check_auto_transfer() {
    assert_eq!(
        manager(0.0).check_auto_transfer(999.0, &queued()),
        (false, false)
    );
    assert_eq!(
        manager(30.0).check_auto_transfer(999.0, &[]),
        (false, false)
    );
    for (idle, owner_idle, want) in [
        (30.0, 30.0, (false, true)),
        (30.0, 45.0, (false, true)),
        (30.0, 20.0, (true, false)),
        (30.0, 15.0, (false, false)),
        (5.0, 0.5, (true, false)),
    ] {
        assert_eq!(
            manager(idle).check_auto_transfer(owner_idle, &queued()),
            want
        );
    }
}

#[test]
fn warning_latch() {
    let tm = manager(30.0);
    let warns = |idle| tm.check_auto_transfer(idle, &queued()).0;
    assert!(warns(22.0));
    assert!(!warns(25.0));
    tm.check_auto_transfer(22.0, &[]);
    assert!(warns(22.0));
    assert!(tm.check_auto_transfer(30.0, &queued()).1);
    assert!(warns(22.0));
    tm.reset_warning();
    assert!(warns(22.0));
}

#[test]
fn transfer_message() {
    let display = manager(30.0);
    display.queue_keystroke("u2", "ls\r");
    let msg = display.build_transfer_message("u1", "u2", TransferReason::Handover);
    assert_eq!(
        serde_json::Value::Object(msg),
        json!({"type": "control_transfer", "from_user_id": "u1", "to_user_id": "u2",
               "reason": "handover", "queued_keys": "ls↵"})
    );
    assert_eq!(display.get_queue_display("u2"), "");

    let replay = TransferManager::new(30.0, QueueMode::Replay).expect("finite");
    replay.queue_keystroke("u2", "ls\r");
    let msg = replay.build_transfer_message("u1", "u2", TransferReason::AutoIdle);
    assert_eq!(msg["queued_keys"], "ls\r");
    assert_eq!(replay.flush_queue("u2"), "");

    for tm in [
        manager(30.0),
        TransferManager::new(30.0, QueueMode::Replay).expect("finite"),
    ] {
        let msg = tm.build_transfer_message("u1", "u2", TransferReason::LeaseExpired);
        assert_eq!(msg["queued_keys"], "");
    }
}

#[test]
fn concurrent_manager() {
    let tm = manager(30.0);
    std::thread::scope(|scope| {
        for g in 0..8 {
            let tm = &tm;
            scope.spawn(move || {
                let id = format!("u{}", g % 4);
                for i in 0..200 {
                    tm.queue_keystroke(&id, "a");
                    tm.get_queue_display(&id);
                    tm.check_auto_transfer(f64::from(i % 40), &queued());
                    tm.build_transfer_message("a", &id, TransferReason::Handover);
                }
            });
        }
    });
}

#[test]
fn non_finite_threshold_is_rejected() {
    for idle in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let got = TransferManager::new(idle, QueueMode::Display).map(|_| ());
        assert_eq!(got, Err(DeckMuxError::InvalidIdleThreshold));
    }
}

#[test]
fn queued_users_are_capped_and_hidden_from_debug() {
    let tm = manager(30.0);
    tm.queue_keystroke("first", "hunter2");
    assert!(!format!("{tm:?}").contains("hunter2"));
    for i in 0..MAX_QUEUED_USERS {
        tm.queue_keystroke(&i.to_string(), "a");
    }
    assert_eq!(tm.flush_queue("first"), "");
    assert_eq!(tm.flush_queue("0"), "a");
}

/// Queued keys may be a password.
#[test]
fn debug_counts_what_is_queued() {
    let tm = manager(30.0);
    tm.queue_keystroke("u1", "hunter2");
    let printed = format!("{tm:?}");
    assert!(printed.contains("queued_users: 1") && printed.contains("warning_sent: false"));
    assert!(!printed.contains("hunter2"));
}
