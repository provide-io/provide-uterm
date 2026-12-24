// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of Go `buffer_test.go`, `pyutil_test.go`, `inputtype_test.go`.

use serde_json::{json, Value};

use super::compat::*;
use super::test_support::*;
use super::*;

fn buf_snap(screen: &str, hash: &str, at: f64) -> Snapshot {
    obj(json!({"screen": screen, "screen_hash": hash, "captured_at": at}))
}

fn manager(size: usize) -> BufferManager {
    BufferManager::with_clock(size, clock(100.0)).unwrap()
}

#[test]
fn creation_recent_and_overflow() {
    let mut m = manager(5);
    let b = m.add_screen(&buf_snap("hi", "h1", 1.0));
    assert_eq!((b.screen.as_str(), b.screen_hash.as_str()), ("hi", "h1"));
    assert!((b.captured_at - 1.0).abs() < f64::EPSILON);
    assert!(b.matched_prompt_id.is_empty());

    let mut m = manager(5);
    for i in 0..3 {
        m.add_screen(&buf_snap("s", &format!("h{i}"), f64::from(i)));
    }
    assert_eq!(m.get_recent(2).len(), 2);
    assert_eq!(m.get_recent(3).len(), 3);
    assert_eq!(m.get_recent(10).len(), 3);

    let mut m = manager(3);
    for i in 0..5 {
        m.add_screen(&buf_snap("s", &format!("h{i}"), f64::from(i)));
    }
    assert_eq!((m.len(), m.max_size()), (3, 3));
    assert_eq!(m.get_recent(10)[0].screen_hash, "h2");
}

#[test]
fn idle_detection_and_clear() {
    let mut m = manager(5);
    assert!(!m.detect_idle_state(0.0));
    m.add_screen(&buf_snap("s", "same", 95.0));
    m.add_screen(&buf_snap("s", "same", 100.0));
    assert!(m.detect_idle_state(2.0));
    m.clear();
    assert!(m.is_empty() && m.get_recent(5).is_empty() && !m.detect_idle_state(0.0));

    let mut m = manager(5);
    m.add_screen(&buf_snap("s1", "h1", 99.0));
    m.add_screen(&buf_snap("s2", "h2", 100.0));
    assert!(!m.detect_idle_state(2.0));
}

#[test]
fn time_since_change_and_captured_at_fallback() {
    let mut m = manager(5);
    let since = [("h1", 10.0), ("h1", 15.0), ("h2", 18.0)]
        .map(|(h, at)| m.add_screen(&buf_snap("s", h, at)).time_since_last_change);
    assert_eq!(format!("{since:?}"), "[0.0, 5.0, 8.0]");

    let missing = m.add_screen(&obj(json!({"screen": "s", "screen_hash": "h"})));
    let bogus = m.add_screen(&obj(json!({"screen": "s", "captured_at": "bogus"})));
    let got = (missing.captured_at, bogus.captured_at);
    assert_eq!(format!("{got:?}"), "(100.0, 100.0)");
    assert!(system_clock()() > 0.0);
}

#[test]
fn truthiness() {
    assert!(!py_truthy(None));
    for (v, want) in [
        (json!(null), false),
        (json!(false), false),
        (json!(true), true),
        (json!(""), false),
        (json!("x"), true),
        (json!(0), false),
        (json!(5), true),
        (json!(0.0), false),
        (json!(1.5), true),
        (json!([]), false),
        (json!([1]), true),
        (json!({}), false),
        (json!({"a": 1}), true),
    ] {
        assert_eq!(py_truthy(Some(&v)), want, "{v}");
    }
}

#[test]
fn int_or_zero() {
    for (v, want) in [
        (json!(null), 0),
        (json!(false), 0),
        (json!(true), 1),
        (json!(""), 0),
        (json!(7), 7),
        (json!(2.9), 2),
        (json!(-3.9), -3),
        (json!("5"), 5),
        (json!("not_an_int"), 0),
        (json!(" 8 "), 8),
        (json!("5.0"), 0),
        (json!([1]), 0),
    ] {
        assert_eq!(py_int_or_0(Some(&v)), want, "{v}");
    }
}

#[test]
fn pattern_helpers_and_formatting() {
    let p = obj(json!({"a": "x", "n": 5, "k": false}));
    assert_eq!(str_or(&p, "a", "d"), "x");
    assert_eq!(str_or(&p, "missing", "d"), "d");
    assert_eq!(str_or(&p, "n", "d"), "d");
    assert!(bool_default_true(&p, "missing") && !bool_default_true(&p, "k"));
    assert_eq!(py_strip("\u{1c} a \u{1f}\n"), "a");

    for (v, name, text) in [
        (json!("x"), "str", "x"),
        (json!(1), "int", "1"),
        (json!(1.5), "float", "1.5"),
        (json!(100.0), "float", "100.0"),
        (json!(true), "bool", "True"),
        (json!(null), "NoneType", "None"),
    ] {
        assert_eq!((py_type_name(&v), py_str(&v).as_str()), (name, text));
    }
    // uv run python -c 'print(str(1e16), str(1e-5), str(-2.5e-7))'
    assert_eq!(py_float_repr(1e16), "1e+16");
    assert_eq!(py_float_repr(1e-5), "1e-05");
    assert_eq!(py_float_repr(-2.5e-7), "-2.5e-07");
    assert_eq!(py_list(&json!(["a", 1])), "['a', 1]");
    assert_eq!(py_list(&Value::from("notalist")), "notalist");
}

#[test]
fn input_types() {
    let any = "Press any key to continue|Press a key now|Hit any key|Strike any key|<more> text\
        |[more] pages|-- more --";
    let single = "Continue? (y/n)|Proceed (yes/no)|Are you sure? Continue?|Quit?|Abort?|Retry?\
        |Delete [y/n]|(q)uit|(a)bort";
    let multi = "Please enter your choice|Type your message here|Input required|Name: |Password: \
        |Username: |Choose: |Select: |Command: |Search: |Some random text with no known phrases";
    for (want, screens) in [
        ("any_key", any),
        ("single_key", single),
        ("multi_key", multi),
    ] {
        for screen in screens.split('|') {
            assert_eq!(auto_detect_input_type(screen), want, "{screen}");
        }
    }
}
