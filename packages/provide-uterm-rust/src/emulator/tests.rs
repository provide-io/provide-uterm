// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ports of the Go package's unit tests, and properties.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use proptest::prelude::*;

use super::*;

fn sized(cols: u32, rows: u32, encoding: Encoding) -> TerminalEmulator {
    let options = EmulatorOptions {
        cols,
        rows,
        encoding,
        ..EmulatorOptions::default()
    };
    TerminalEmulator::new(options).unwrap()
}

fn fed(cols: u32, rows: u32, output: impl AsRef<[u8]>) -> TerminalEmulator {
    let mut emulator = sized(cols, rows, Encoding::Cp437);
    emulator.process(output.as_ref());
    emulator
}

#[test]
fn defaults() {
    let mut e = TerminalEmulator::new(EmulatorOptions::default()).unwrap();
    assert_eq!((e.cols(), e.rows()), (80, 25));
    assert_eq!((e.screen().columns(), e.screen().lines()), (80, 25));
    let snapshot = e.get_snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (80, 25));
    assert_eq!(snapshot.term, "ANSI");
    assert!(snapshot.captured_at > 1.6e9);
    assert_eq!(snapshot.prompt_detected, None);
}

#[test]
fn encodings() {
    for encoding in [Encoding::Cp437, Encoding::Utf8] {
        assert_eq!(encoding.to_string().parse(), Ok(encoding));
    }
    let error = "latin-1".parse::<Encoding>().unwrap_err();
    assert_eq!(error.to_string(), r#"unknown terminal encoding "latin-1""#);
    let bytes = [0xcd, 0xe4, 0xb8, 0xad];
    assert_eq!(fed(6, 1, bytes).get_snapshot().screen, "═Σ╕¡  ");
}

#[test]
fn sizes_are_validated() {
    let mut e = fed(20, 4, "content");
    for (cols, rows) in [(0, 25), (80, 0), (2049, 1), (1, u32::MAX)] {
        let error = InvalidSize { cols, rows };
        let options = EmulatorOptions {
            cols,
            rows,
            ..EmulatorOptions::default()
        };
        assert_eq!(TerminalEmulator::new(options).unwrap_err(), error);
        assert_eq!(e.resize(cols, rows), Err(error));
        assert_eq!((e.cols(), e.rows()), (20, 4));
    }
    let error = InvalidSize { cols: 0, rows: 25 };
    assert_eq!(
        error.to_string(),
        "terminal size 0x25 is outside 1x1 to 2048x2048"
    );
}

#[test]
fn a_snapshot_is_cached_until_the_screen_changes() {
    let mut e = sized(20, 4, Encoding::Cp437);
    let first = e.get_snapshot();
    let second = e.get_snapshot();
    assert!(second.captured_at >= first.captured_at);
    assert_eq!(second.screen_hash, first.screen_hash);
    e.process(b"hi");
    let third = e.get_snapshot();
    assert_ne!(third.screen_hash, first.screen_hash);
    assert!(third.screen.starts_with("hi"));
}

#[test]
fn raw_tail_is_bounded_in_characters() {
    let mut e = sized(20, 4, Encoding::Cp437);
    for _ in 0..4 {
        e.process(&[b'x'; 1500]);
    }
    assert_eq!(e.raw_tail(), "x".repeat(RAW_TAIL_CHARS));
    e.process(&[0xc9, 0xc9]);
    e.process(b"");
    let tail = "x".repeat(RAW_TAIL_CHARS - 2) + "╔╔";
    assert_eq!(e.raw_tail(), tail);
    // Python keeps 4096 of these too, recorded; Go keeps 4096 bytes, 1365.
    assert_eq!(fed(6, 2, [0xc9; 5000]).raw_tail().chars().count(), 4096);
}

#[test]
fn cursor_at_end() {
    for (output, want) in [
        ("line1\r\nline2\x1b[1;1H", false),
        ("line1\r\n", true),
        ("", true),
        ("prompt> \x1b[1;6H", true),
        ("prompt> \x1b[1;5H", false),
    ] {
        assert_eq!(
            fed(20, 4, output).get_snapshot().cursor_at_end,
            want,
            "{output:?}"
        );
    }
}

#[test]
fn reset_and_resize() {
    let mut e = fed(20, 4, "content");
    e.reset();
    assert_eq!(e.get_snapshot().screen.trim(), "");
    assert_eq!(e.raw_tail(), "content");
    e.resize(10, 2).unwrap();
    let snapshot = e.get_snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (10, 2));
    assert_eq!(snapshot.screen, format!("{0}\n{0}", " ".repeat(10)));
}

/// The screen goes to 132 columns, the emulator does not, as in the reference.
#[test]
fn deccolm_leaves_the_reported_size() {
    let mut e = fed(20, 2, "\x1b[?3h");
    assert_eq!(e.screen().columns(), 132);
    assert_eq!((e.cols(), e.get_snapshot().cols), (20, 20));
    let row = format!("\x1b[0m{}\x1b[0m\n", " ".repeat(20));
    assert!(e.ansi_screen().starts_with(&row));
}

#[test]
fn debug_hides_the_screen() {
    let debug = format!("{:?}", fed(20, 2, "hunter2"));
    assert!(
        debug.contains("cols: 20") && !debug.contains("hunter2"),
        "{debug}"
    );
}

/// A sink, and what it was handed.
fn sink() -> (TextSink, Arc<Mutex<Vec<String>>>) {
    let rows = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&rows);
    let sink = move |row: &str| kept.lock().unwrap().push(row.to_owned());
    (Box::new(sink), rows)
}

#[test]
fn scrollback() {
    let cases: [(u32, u32, &str, &[&str]); 9] = [
        (
            10,
            3,
            "one  \r\ntwo\r\nthree\r\nfour\r\nfive",
            &["one", "two"],
        ),
        (10, 3, "one\r\ntwo\r\n", &[]),
        // Autowrap at the bottom row.
        (4, 2, "top\r\nabcdef", &["top"]),
        (10, 3, "\x1b[?47ha\r\nb\r\nc\r\nd", &[]),
        (10, 3, "\x1b[?1047ha\r\nb\r\nc\r\nd", &[]),
        (10, 3, "\x1b[?1049ha\r\nb\r\nc\r\nd", &[]),
        // A region that starts at the top, and one that does not.
        (10, 4, "\x1b[1;3rA\r\nB\r\nC\r\nD", &["A"]),
        (10, 4, "title\x1b[2;4r\x1b[2;1HA\r\nB\r\nC\r\nD", &[]),
        (6, 1, "中文\r\n", &["中文"]),
    ];
    for (cols, rows, output, want) in cases {
        let mut e = sized(cols, rows, Encoding::Utf8);
        let (sink, handed) = sink();
        e.set_scrollback_sink(Some(sink));
        e.process(output.as_bytes());
        assert_eq!(*handed.lock().unwrap(), want, "{output:?}");
    }
}

#[test]
fn a_reset_keeps_the_sink_and_none_stops_it() {
    let mut e = sized(10, 2, Encoding::Utf8);
    let (sink, handed) = sink();
    e.set_scrollback_sink(Some(sink));
    e.reset();
    e.process(b"a\r\nb\r\n");
    assert_eq!(*handed.lock().unwrap(), ["a"]);
    e.set_scrollback_sink(None);
    e.process(b"c\r\n");
    assert_eq!(*handed.lock().unwrap(), ["a"]);
}

/// The snapshot from its last row on.
fn suffix(cols: u32, rows: u32, output: &str) -> String {
    let screen = fed(cols, rows, output).ansi_screen();
    screen.rsplit('\n').next().unwrap().to_owned()
}

#[test]
fn snapshot_state() {
    let deferred = format!("\x1b[2;1H{}\x1b[32mY", "x".repeat(19));
    let origin = format!("\x1b[2;4r\x1b[?6h\x1b[2;1H{}", "z".repeat(20));
    let cases = [
        (5, "top\r\n\x1b[2Bmid\x1b[3D", "\x1b[4;1H"),
        (
            5,
            "\x1b[1;3;4;5;7;9;38;5;208;48;2;1;2;3mX",
            "\x1b[0;1;3;4;5;7;9;38;2;255;135;0;48;2;1;2;3m",
        ),
        (
            10,
            "\x1b[3;7r\x1b[?6h\x1b[2;4H",
            "\x1b[3;7r\x1b[?6h\x1b[?7h\x1b[4l\x1b[2;4H",
        ),
        (10, "\x1b[1;10r", " \x1b[0m\x1b[r\x1b[?6l"),
        (4, &deferred, "\x1b[2;20H\x1b[0;32mY"),
        (6, &origin, "\x1b[2;20H"),
        (3, "abcdef\r\x1b[4h", "\x1b[4h"),
        (3, "\x1b[20h\x1b[5Cab", "\x1b[20h"),
        (
            3,
            "\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h",
            "\x1b[?1h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?2004h",
        ),
    ];
    for (rows, output, want) in cases {
        let got = suffix(20, rows, output);
        assert!(got.contains(want), "{output:?}: {got:?}");
    }
    assert!(suffix(20, 5, "\x1b[?25l").ends_with("\x1b[?25l"));
    let mut alternate = fed(20, 3, "\x1b[?1049hgame");
    assert!(alternate.ansi_screen().starts_with("\x1b[?1049h\x1b[H"));
    alternate.process(b"\x1b[?1049l");
    assert!(alternate.ansi_screen().starts_with("\x1b[0m"));
    let cells = fed(10, 2, "\x1b[3mI\x1b[0;9mS\x1b[0;1;3;4;5;7;9mA\x1b[m").ansi_screen();
    let want = "\x1b[0;3mI\x1b[0;9mS\x1b[0;1;3;4;5;7;9mA\x1b[0m ";
    assert!(cells.starts_with(want), "{cells:?}");
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        prop::collection::vec(any::<u8>(), 0..6),
        "[ -~]{1,8}".prop_map(String::into_bytes),
        "\x1b\\[[?]?[0-9;]{0,6}[@-~]".prop_map(String::into_bytes),
        prop::sample::select(vec!["é", "中", "😀", "\r\n", "\x0e", "\x1b)0"])
            .prop_map(|text| text.as_bytes().to_vec()),
    ];
    prop::collection::vec(piece, 0..16).prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn any_output_is_shown(output in bytes(), cols in 1..30_u32, rows in 1..10_u32, utf8 in any::<bool>()) {
        let encoding = if utf8 { Encoding::Utf8 } else { Encoding::Cp437 };
        let mut e = sized(cols, rows, encoding);
        e.process(&output);
        let snapshot = e.get_snapshot();
        prop_assert_eq!(snapshot.screen.split('\n').count(), rows as usize);
        prop_assert!((0..i64::from(rows)).contains(&snapshot.cursor.y));
        prop_assert!(snapshot.raw_tail.chars().count() <= RAW_TAIL_CHARS);
        prop_assert!(e.ansi_screen().ends_with('h') || e.ansi_screen().ends_with('l'));
        e.resize(rows, cols).unwrap();
        prop_assert_eq!(e.get_snapshot().screen.split('\n').count(), cols as usize);
    }

    /// Text without control characters is shown and kept the same however its
    /// bytes are split between reads.
    #[test]
    fn utf8_text_may_be_split_anywhere(text in "[ -~é中😀]{0,40}", at in any::<prop::sample::Index>()) {
        let mut whole = sized(12, 4, Encoding::Utf8);
        whole.process(text.as_bytes());
        let mut split = sized(12, 4, Encoding::Utf8);
        let (head, tail) = text.as_bytes().split_at(at.index(text.len() + 1));
        split.process(head);
        split.process(tail);
        prop_assert_eq!(split.raw_tail(), &text);
        prop_assert_eq!(split.get_snapshot().screen, whole.get_snapshot().screen);
        prop_assert_eq!(split.ansi_screen(), whole.ansi_screen());
    }
}

#[test]
fn worker_emulator_corpus() {
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../../spec/worker_emulator.json")).unwrap();
    let mut failed = Vec::new();
    for row in corpus["controls"].as_array().unwrap() {
        let bytes = row["input"].as_str().unwrap().as_bytes();
        for split in 0..=bytes.len() {
            let mut term = sized(80, 3, Encoding::Utf8);
            term.worker_output(std::str::from_utf8(&bytes[..split]).unwrap());
            term.worker_output(std::str::from_utf8(&bytes[split..]).unwrap());
            let snap = term.get_snapshot();
            if snap.screen.trim_end() != row["text"].as_str().unwrap()
                || row["x"] != snap.cursor.x
                || row["y"] != snap.cursor.y
            {
                failed.push(row["name"].clone());
                break;
            }
        }
    }
    for row in corpus["modes"].as_array().unwrap() {
        let set = row["set"].as_str().unwrap();
        for split in 0..=set.len() {
            let mut term = sized(80, 3, Encoding::Utf8);
            let (first, second) = set.split_at(split);
            term.worker_output(first);
            term.worker_output(second);
            term.worker_output("T");
            if !term
                .ansi_screen()
                .contains(set.replace(">1u", "=1u").trim_start_matches("\x1b["))
            {
                failed.push(row["name"].clone());
                break;
            }
        }
    }
    for row in corpus["queries"].as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        for split in 0..=input.len() {
            let mut term = sized(80, 3, Encoding::Utf8);
            term.worker_output("\x1b[2;3H");
            let (first, second) = input.split_at(split);
            let (a, b) = term.worker_output(first);
            let (c, d) = term.worker_output(second);
            assert_eq!(a + c.as_str(), "");
            assert_eq!(b + d.as_str(), row["reply"].as_str().unwrap());
        }
    }
    assert_eq!(failed, Vec::<serde_json::Value>::new());
}

#[test]
fn worker_emulator_keeps_both_buffers_and_bounded_control_state() {
    for mode in [47, 1047, 1049] {
        let mut term = sized(80, 5, Encoding::Utf8);
        term.worker_output(&format!("main\x1b[?{mode}hother"));
        assert_eq!(term.get_snapshot().screen.trim_end(), "other");
        term.resize(64, 4).unwrap();
        term.worker_output(&format!("\x1b[?{mode}l!"));
        assert_eq!(term.get_snapshot().screen.trim_end(), "main!");
        term.worker_output("\x1b_");
        for _ in 0..256 {
            assert_eq!(
                term.worker_output(&"X".repeat(4096)),
                (String::new(), String::new())
            );
        }
        let (shown, reply) = term.worker_output("\x18B\x1b[6n");
        assert_eq!(shown, "B");
        assert_eq!(reply, "\x1b[1;7R");
        assert_eq!(
            term.worker_output(&format!("\x1b[{}zC", "1".repeat(2048)))
                .0,
            "C"
        );
        term.worker_output("\x1b[>1u\x1b[>2u\x1b[<u");
        assert!(term.ansi_screen().contains("\x1b[=1u"));
        term.worker_output("\x1b[38;5;131;48;5;10mX\x1b[38;2;175;95;95mY");
        let paint = term.ansi_screen();
        assert!(paint.contains("38;5;131") && paint.contains("38;2;175;95;95"));
    }
}

#[test]
fn worker_emulator_styles() {
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../../spec/worker_emulator.json")).unwrap();
    for row in corpus["styles"].as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        for split in 0..=input.len() {
            let mut term = sized(80, 3, Encoding::Utf8);
            let (first, second) = input.split_at(split);
            term.worker_output(first);
            term.worker_output(second);
            assert_eq!(term.get_snapshot().screen.trim_end(), "X");
            let paint = term.ansi_screen();
            let before = paint.split_once('X').unwrap().0;
            let sgr = before.rsplit_once("\x1b[").unwrap().1.trim_end_matches('m');
            let codes = format!(";{sgr};");
            for (key, wanted) in [("expected", true), ("absent", false)] {
                for code in row[key].as_array().unwrap() {
                    assert_eq!(
                        codes.contains(&format!(";{};", code.as_str().unwrap())),
                        wanted,
                        "{row} {paint:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn worker_emulator_reports_observed_state() {
    let request = "\x1b]10;?\x07\x1b]11;?\x1b\\\x1b[?u\x1b[?1004$p\x1b[?25$p";
    for split in 0..=request.len() {
        let mut term = sized(80, 3, Encoding::Utf8);
        term.worker_colors(Some([18, 52, 86]), Some([171, 0, 255]));
        term.worker_output("\x1b[>3u\x1b[?1004h\x1b[?25l");
        let (a, b) = request.split_at(split);
        let (live, reply) = term.worker_output(a);
        let (more, rest) = term.worker_output(b);
        assert_eq!(live + &more, "");
        assert_eq!(reply+&rest,"\x1b]10;rgb:1212/3434/5656\x1b\\\x1b]11;rgb:abab/0000/ffff\x1b\\\x1b[?3u\x1b[?1004;1$y\x1b[?25;2$y");
    }
}
