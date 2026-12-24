// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from the Go `lineeditor` package.

use std::sync::{Arc, Mutex};

use super::*;

#[derive(Clone, Default)]
struct Recorder {
    out: Arc<Mutex<String>>,
    fail: Arc<Mutex<bool>>,
}

impl Recorder {
    fn editor(&self, max_length: usize, password_mode: bool) -> LineEditor {
        let rec = self.clone();
        let write: WriteFn = Box::new(move |text: &str| {
            if *rec.fail.lock().unwrap() {
                return Err("broken pipe".into());
            }
            rec.out.lock().unwrap().push_str(text);
            Ok(())
        });
        LineEditor::new(max_length, password_mode, Some(write)).expect("max length")
    }

    fn take(&self) -> String {
        std::mem::take(&mut *self.out.lock().unwrap())
    }
}

fn type_str(editor: &mut LineEditor, text: &str) -> Option<String> {
    text.chars()
        .find_map(|c| editor.process_char(c).expect("write"))
}

fn silent() -> LineEditor {
    LineEditor::new(80, false, None).expect("max length")
}

#[test]
fn type_and_enter() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    assert_eq!(type_str(&mut e, "hello\r").as_deref(), Some("hello"));
    assert_eq!(rec.take(), "hello\r\n");
    assert_eq!(e.buffer(), "");
}

#[test]
fn newline_completes_and_zero_selects_default() {
    let mut e = LineEditor::new(0, false, None).expect("max length");
    assert_eq!(type_str(&mut e, "ok\n").as_deref(), Some("ok"));
    assert_eq!(e.max_length(), 80);
}

#[test]
fn backspace() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "abc");
    rec.take();
    type_str(&mut e, "\x7f");
    assert_eq!(
        (e.buffer().as_str(), rec.take().as_str()),
        ("ab", "\x08 \x1b[1D")
    );
    type_str(&mut e, "z");
    assert_eq!(e.buffer(), "abz");
    let mut empty = rec.editor(80, false);
    rec.take();
    type_str(&mut empty, "\x08");
    assert_eq!(rec.take(), "");
}

#[test]
fn backspace_mid_line() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "abcd\x01\x06\x06");
    rec.take();
    type_str(&mut e, "\x7f");
    assert_eq!(e.buffer(), "acd");
    assert_eq!(rec.take(), "\x08cd \x1b[3D");
}

#[test]
fn movement_keys() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "abc");
    rec.take();
    for (key, want) in [
        ("\x01", "\x1b[3D"),
        ("\x01", ""),
        ("\x02", ""),
        ("\x05", "\x1b[3C"),
        ("\x05", ""),
        ("\x02", "\x1b[D"),
        ("\x06", "\x1b[C"),
        ("\x06", ""),
    ] {
        type_str(&mut e, key);
        assert_eq!(rec.take(), want, "{key:?}");
    }
}

#[test]
fn ctrl_u_kills_backward() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "abcd\x02\x02");
    rec.take();
    type_str(&mut e, "\x15");
    assert_eq!(e.buffer(), "cd");
    assert_eq!(rec.take(), "\x1b[2Dcd\x1b[K\x1b[2D");
    let mut e2 = rec.editor(80, false);
    type_str(&mut e2, "xy");
    rec.take();
    type_str(&mut e2, "\x15");
    assert_eq!(
        (e2.buffer().as_str(), rec.take().as_str()),
        ("", "\x1b[2D\x1b[K")
    );
    type_str(&mut e2, "\x15");
    assert_eq!(rec.take(), "");
}

#[test]
fn ctrl_k_kills_forward() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "abcd\x01");
    rec.take();
    type_str(&mut e, "\x0b");
    assert_eq!((e.buffer().as_str(), rec.take().as_str()), ("", "\x1b[K"));
    type_str(&mut e, "\x0b");
    assert_eq!(rec.take(), "");
}

#[test]
fn ctrl_w_kills_word_backward() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "foo bar  ");
    rec.take();
    type_str(&mut e, "\x17");
    assert_eq!(e.buffer(), "foo ");
    assert_eq!(rec.take(), "\x1b[5D\x1b[K");

    let mut e2 = rec.editor(80, false);
    type_str(&mut e2, "one two three");
    type_str(&mut e2, &"\x02".repeat(6));
    rec.take();
    type_str(&mut e2, "\x17");
    assert_eq!(e2.buffer(), "one  three");
    assert_eq!(rec.take(), "\x1b[3D three\x1b[K\x1b[6D");

    let mut e3 = rec.editor(80, false);
    rec.take();
    type_str(&mut e3, "\x17");
    assert_eq!(rec.take(), "");
    for start in ["foo", "   "] {
        let mut e = silent();
        type_str(&mut e, start);
        type_str(&mut e, "\x17");
        assert_eq!(e.buffer(), "");
    }
}

#[test]
fn max_length_beeps_and_mid_line_insert() {
    let rec = Recorder::default();
    let mut e = rec.editor(3, false);
    type_str(&mut e, "abc");
    rec.take();
    type_str(&mut e, "d");
    assert_eq!((e.buffer().as_str(), rec.take().as_str()), ("abc", "\x07"));

    let mut e2 = rec.editor(80, false);
    type_str(&mut e2, "ac\x02");
    rec.take();
    type_str(&mut e2, "b");
    assert_eq!(
        (e2.buffer().as_str(), rec.take().as_str()),
        ("abc", "bc\x1b[1D")
    );
}

#[test]
fn password_mode_masks() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, true);
    type_str(&mut e, "ab");
    assert_eq!(rec.take(), "**");
    type_str(&mut e, "\x02");
    rec.take();
    type_str(&mut e, "x");
    assert_eq!(
        (e.buffer().as_str(), rec.take().as_str()),
        ("axb", "**\x1b[1D")
    );
    assert_eq!(type_str(&mut e, "\r").as_deref(), Some("axb"));
}

#[test]
fn setters_and_reset() {
    let mut e = silent();
    e.set_max_length(2).expect("max length");
    e.set_password_mode(true);
    type_str(&mut e, "abc");
    assert_eq!(e.buffer(), "ab");
    e.reset();
    assert_eq!((e.buffer().as_str(), e.cursor_pos()), ("", 0));
}

#[test]
fn write_errors_propagate() {
    let rec = Recorder::default();
    let mut e = rec.editor(80, false);
    type_str(&mut e, "hi");
    *rec.fail.lock().unwrap() = true;
    let err = e.process_char('a').expect_err("write fails");
    assert_eq!(err.line, None);
    assert_eq!(err.to_string(), "line editor write failed: broken pipe");
    // Enter still hands back the completed line.
    let err = e.process_char('\r').expect_err("write fails");
    assert_eq!(err.line.as_deref(), Some("hia"));
}

#[test]
fn unicode_characters() {
    let mut e = silent();
    type_str(&mut e, "é→");
    assert_eq!(e.buffer(), "é→");
    type_str(&mut e, "\x7f");
    assert_eq!(e.buffer(), "é");
}

#[test]
fn max_length_is_bounded() {
    let too_long = MAX_LINE_LENGTH + 1;
    let got = LineEditor::new(too_long, false, None).err();
    assert_eq!(got, Some(InvalidMaxLength(too_long)));
    let mut e = silent();
    assert!(e.set_max_length(too_long).is_err());
    assert_eq!(e.max_length(), 80);
}
