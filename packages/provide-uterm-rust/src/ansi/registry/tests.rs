// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `registry_test.go` and the `NormalizeColors` cases.
//!
//! The registry is process-global and tests run in parallel, so tests that
//! change it take `LOCK`, and their handlers act only on the marker `@@`,
//! which no other test feeds through `normalize_colors`.

use std::sync::{Mutex, MutexGuard};

use super::*;

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

const BUILTINS: [&str; 4] = [
    "brace_tokens",
    "extended_tokens",
    "tilde_codes",
    "pipe_codes",
];

#[test]
fn builtins_registered() {
    let _guard = lock();
    assert_eq!(registered_dialects(), BUILTINS);
}

#[test]
fn register_unregister_and_errors() {
    let _guard = lock();
    register_color_dialect("temp", str::to_owned).expect("register");
    assert!(registered_dialects().contains(&"temp".to_owned()));
    let dup = register_color_dialect("pipe_codes", str::to_owned).expect_err("duplicate");
    assert!(dup.to_string().contains("already registered"), "{dup}");
    unregister_color_dialect("temp").expect("unregister");
    assert_eq!(registered_dialects(), BUILTINS);
    let missing = unregister_color_dialect("nonexistent").expect_err("missing");
    assert!(missing.to_string().contains("not registered"), "{missing}");
}

#[test]
fn names_and_count_are_bounded() {
    let _guard = lock();
    for bad in [String::new(), "n".repeat(MAX_DIALECT_NAME_BYTES + 1)] {
        let got = register_color_dialect(&bad, str::to_owned);
        assert_eq!(got, Err(DialectError::InvalidName));
    }
    let names: Vec<String> = (BUILTINS.len()..MAX_DIALECTS)
        .map(|i| format!("filler{i}"))
        .collect();
    for name in &names {
        register_color_dialect(name, str::to_owned).expect("room");
    }
    let got = register_color_dialect("one_too_many", str::to_owned);
    for name in &names {
        unregister_color_dialect(name).expect("cleanup");
    }
    assert_eq!(got, Err(DialectError::TooMany));
    assert_eq!(registered_dialects(), BUILTINS);
}

#[test]
fn dialects_chain_in_order() {
    let _guard = lock();
    register_color_dialect("upper_x", |s| s.replace("@@x", "@@X")).expect("register");
    register_color_dialect("bang", |s| {
        if s.starts_with("@@X") {
            format!("{s}!")
        } else {
            s.to_owned()
        }
    })
    .expect("register");
    let got = normalize_colors("@@xyz");
    unregister_color_dialect("upper_x").expect("cleanup");
    unregister_color_dialect("bang").expect("cleanup");
    assert_eq!(got, "@@Xyz!");
}

#[test]
fn normalize_colors_cases() {
    let cases = [
        ("{P3}text", "\x1b[33mtext"),
        ("{T3}", "\x1b[43m"),
        ("{F196}text", "\x1b[38;5;196mtext"),
        ("{B45}text", "\x1b[48;5;45mtext"),
        ("no tokens here", "no tokens here"),
        ("{+Bw}Daily Journal{NK}", "\x1b[1;37mDaily Journal\x1b[0m"),
        ("|04red|00", "\x1b[31mred\x1b[30m"),
        ("~1text~0", "\x1b[0;1;32mtext\x1b[0m"),
    ];
    for (input, want) in cases {
        assert_eq!(normalize_colors(input), want, "input {input:?}");
    }
}

#[test]
fn preview_ansi_aliases_normalize_colors() {
    let input = "|04Red{+g}Go~0";
    assert_eq!(preview_ansi(input), normalize_colors(input));
}
