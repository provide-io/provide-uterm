// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::json;

use crate::deckmux::{TransferManager, MAX_QUEUE_LENGTH};

fn manager(idle: f64) -> TransferManager {
    TransferManager::new(idle, "")
}

fn queued() -> Vec<String> {
    vec!["u2".to_owned()]
}

#[test]
fn properties() {
    assert!(manager(30.0).auto_transfer_enabled());
    assert!(!manager(0.0).auto_transfer_enabled());
    assert!(!manager(-1.0).auto_transfer_enabled());
    assert_eq!(manager(30.0).queue_mode(), "display");
    assert_eq!(TransferManager::new(30.0, "replay").queue_mode(), "replay");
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
    let display = TransferManager::new(30.0, "display");
    display.queue_keystroke("u2", "ls\r");
    let msg = display.build_transfer_message("u1", "u2", "handover");
    assert_eq!(
        serde_json::Value::Object(msg),
        json!({"type": "control_transfer", "from_user_id": "u1", "to_user_id": "u2",
               "reason": "handover", "queued_keys": "ls↵"})
    );
    assert_eq!(display.get_queue_display("u2"), "");

    let replay = TransferManager::new(30.0, "replay");
    replay.queue_keystroke("u2", "ls\r");
    let msg = replay.build_transfer_message("u1", "u2", "auto_idle");
    assert_eq!(msg["queued_keys"], "ls\r");
    assert_eq!(replay.flush_queue("u2"), "");

    for tm in [manager(30.0), TransferManager::new(30.0, "replay")] {
        let msg = tm.build_transfer_message("u1", "u2", "lease_expired");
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
                    tm.build_transfer_message("a", &id, "handover");
                }
            });
        }
    });
}
