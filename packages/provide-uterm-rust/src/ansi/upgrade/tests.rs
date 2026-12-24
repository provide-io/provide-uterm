// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Port of `upgrade_test.go` (and the `mapIndex` cases of `ansi_test.go`).
//! Bold-foreground expectations follow Python, not Go.

use super::*;

#[test]
fn map_index_cases() {
    let cases = [
        (29, None),
        (30, Some(0)),
        (37, Some(7)),
        (38, None),
        (39, None),
        (40, Some(0)),
        (47, Some(7)),
        (48, None),
        (89, None),
        (90, Some(8)),
        (97, Some(15)),
        (98, None),
        (99, None),
        (100, Some(8)),
        (107, Some(15)),
        (108, None),
        (1, None),
        (0, None),
    ];
    for (code, want) in cases {
        assert_eq!(map_index(code).map(|(i, _)| i), want, "code {code}");
    }
}

#[test]
fn normalize_digits_cases() {
    for (input, want) in [
        ("000", "0"),
        ("0", "0"),
        ("0031", "31"),
        ("31", "31"),
        ("99999999999999999999", "99999999999999999999"),
    ] {
        assert_eq!(normalize_digits(input), want);
    }
}

#[test]
fn upgrade_256_exact() {
    let cases = [
        ("\x1b[31mtext\x1b[0m", "\x1b[38;5;160mtext\x1b[0m"),
        ("\x1b[30m", "\x1b[38;5;0m"),
        ("\x1b[37m", "\x1b[38;5;252m"),
        ("\x1b[90m", "\x1b[38;5;244m"),
        ("\x1b[97m", "\x1b[38;5;231m"),
        ("\x1b[40m", "\x1b[48;5;0m"),
        ("\x1b[47m", "\x1b[48;5;252m"),
        ("\x1b[100m", "\x1b[48;5;244m"),
        ("\x1b[107m", "\x1b[48;5;231m"),
        ("\x1b[91mtext", "\x1b[38;5;196mtext"),
        ("\x1b[101mtext", "\x1b[48;5;196mtext"),
        ("\x1b[29m", "\x1b[29m"),
        ("\x1b[39m", "\x1b[39m"),
        ("\x1b[89m", "\x1b[89m"),
        ("\x1b[98m", "\x1b[98m"),
        ("\x1b[99m", "\x1b[99m"),
        ("\x1b[108m", "\x1b[108m"),
        ("\x1b[38;5;100mtext", "\x1b[38;5;100mtext"),
        ("\x1b[48;5;100m", "\x1b[48;5;100m"),
        ("\x1b[48;2;10;20;30m", "\x1b[48;2;10;20;30m"),
        ("\x1b[m", "\x1b[m"),
        ("\x1b[;31m", "\x1b[38;5;160m"),
        ("\x1b[;;m", "\x1b[;;m"),
        ("\x1b[1m", "\x1b[1m"),
        ("\x1b[41m", "\x1b[48;5;160m"),
        // Python (and ansi_golden.json) brightens a bold foreground; the Go
        // test expects 160 here.
        ("\x1b[1;31m", "\x1b[1;38;5;196m"),
        ("\x1b[1;42m", "\x1b[1;48;5;34m"),
        ("\x1b[1;m", "\x1b[1m"),
        ("\x1b[0031m", "\x1b[38;5;160m"),
        ("\x1b[99999999999999999999m", "\x1b[99999999999999999999m"),
        ("{P3}", "{F184}"),
        ("{T3}", "{B184}"),
        ("{P0}", "{F0}"),
        ("{T0}", "{B0}"),
        ("{P8}", "{F244}"),
        ("{T8}", "{B244}"),
        ("{P15}", "{F231}"),
        ("{T15}", "{B231}"),
        ("{P16}", "{F0}"),
        ("{T16}", "{B0}"),
        ("no colors", "no colors"),
    ];
    for (input, want) in cases {
        assert_eq!(upgrade_to_256(input, None), want, "input {input:?}");
    }
}

#[test]
fn upgrade_truecolor_exact() {
    let cases = [
        ("\x1b[31mtext", "\x1b[38;2;215;0;0mtext"),
        ("\x1b[30m", "\x1b[38;2;0;0;0m"),
        ("\x1b[37m", "\x1b[38;2;208;208;208m"),
        ("\x1b[90m", "\x1b[38;2;128;128;128m"),
        ("\x1b[97m", "\x1b[38;2;255;255;255m"),
        ("\x1b[40m", "\x1b[48;2;0;0;0m"),
        ("\x1b[47m", "\x1b[48;2;208;208;208m"),
        ("\x1b[100m", "\x1b[48;2;128;128;128m"),
        ("\x1b[107m", "\x1b[48;2;255;255;255m"),
        ("\x1b[41mtext", "\x1b[48;2;215;0;0mtext"),
        ("\x1b[38;2;100;200;50mtext", "\x1b[38;2;100;200;50mtext"),
        ("\x1b[48;5;100m", "\x1b[48;5;100m"),
        ("\x1b[48;2;10;20;30m", "\x1b[48;2;10;20;30m"),
        ("\x1b[m", "\x1b[m"),
        ("\x1b[;31m", "\x1b[38;2;215;0;0m"),
        ("\x1b[;;m", "\x1b[;;m"),
        ("\x1b[1m", "\x1b[1m"),
        // Bold brightens, as in Python (Go expects the dim red).
        ("\x1b[1;31m", "\x1b[1;38;2;255;0;0m"),
        ("\x1b[1;42m", "\x1b[1;48;2;0;175;0m"),
        ("\x1b[99999999999999999999m", "\x1b[99999999999999999999m"),
        ("{P3}", "\x1b[38;2;215;215;0m"),
        ("{T3}", "\x1b[48;2;215;215;0m"),
        ("{P0}", "\x1b[38;2;0;0;0m"),
        ("{T8}", "\x1b[48;2;128;128;128m"),
        ("{P16}", "\x1b[38;2;0;0;0m"),
        ("{T16}", "\x1b[48;2;0;0;0m"),
        ("no colors", "no colors"),
    ];
    for (input, want) in cases {
        assert_eq!(upgrade_to_truecolor(input, None), want, "input {input:?}");
    }
}

#[test]
fn explicit_and_default_palettes() {
    assert!(upgrade_to_256("\x1b[31mtext", Some(&[10; 16])).contains("38;5;10"));
    let mut custom = [0; 16];
    custom[1] = 196;
    assert!(upgrade_to_truecolor("\x1b[31mtext", Some(&custom)).contains("38;2;255;0;0"));
    let input = "\x1b[32mtext";
    let default = Some(&DEFAULT_PALETTE);
    assert_eq!(upgrade_to_256(input, None), upgrade_to_256(input, default));
    assert_eq!(
        upgrade_to_truecolor(input, None),
        upgrade_to_truecolor(input, default)
    );
}
