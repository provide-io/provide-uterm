// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the CPython-recorded render corpora of the TypeScript port and the
//! shared wide-character snapshot corpus, in place.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use std::fs;

use image::{Rgba, RgbaImage};
use provide_uterm::render::{
    ansi_to_segments, nearest_16, nearest_256, render_frame, render_screen_lines,
    screen_state_prefix, screen_state_suffix, style_to_sgr, tokens_to_segments, xterm_256_palette,
    ColorMode, Rgb, Segment, Style, ANSI16_PALETTE, SEGMENT_COLOR_NAMES,
};
use provide_uterm::vt::{Screen, Stream};
use regex::Regex;
use serde_json::{json, Value};

fn read(path: &str) -> Value {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let raw = fs::read_to_string(format!("{root}/{path}")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn corpus(name: &str) -> Value {
    read(&format!("packages/provide-uterm-ts/testdata/{name}.json"))
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}

fn rgb(value: &Value) -> Rgb {
    let [r, g, b] = serde_json::from_value(value.clone()).unwrap();
    Rgb { r, g, b }
}

#[test]
fn palettes() {
    let golden = corpus("palette_golden");
    let ansi16 = ANSI16_PALETTE.map(|e| json!([e.rgb.r, e.rgb.g, e.rgb.b, e.fg_code, e.bg_code]));
    assert_eq!(json!(ansi16), golden["ansi16"]);
    let xterm = xterm_256_palette().map(|c| json!([c.r, c.g, c.b]));
    assert_eq!(json!(xterm.to_vec()), golden["xterm256"]);
    assert_eq!(
        json!(ANSI16_PALETTE.map(|e| nearest_16(e.rgb))),
        golden["round_trip_16"]
    );
    assert_eq!(
        json!(xterm_256_palette().map(nearest_256).to_vec()),
        golden["round_trip_256"]
    );

    let (cases, sweep) = (list(&golden, "cases"), list(&golden, "sweep"));
    assert_eq!((cases.len(), sweep.len()), (15, 216));
    // `Rgb` cannot hold the one color outside the range.
    let in_range = cases
        .iter()
        .filter(|case| case["name"] != "a colour outside the range");
    assert_eq!(in_range.clone().count(), 14);
    for case in in_range.chain(sweep) {
        let color = rgb(&case["rgb"]);
        assert_eq!(json!(nearest_16(color)), case["ansi16"], "{case}");
        assert_eq!(json!(nearest_256(color)), case["xterm256"], "{case}");
    }
}

fn segments_json(segments: &[Segment]) -> Value {
    segments
        .iter()
        .map(|s| json!({"text": s.text, "color": s.color, "bold": s.bold}))
        .collect()
}

#[test]
fn segments() {
    let golden = corpus("segments_golden");
    assert_eq!(json!(SEGMENT_COLOR_NAMES), golden["color_names"]);
    let (ansi, tokens) = (list(&golden, "ansi"), list(&golden, "tokens"));
    assert_eq!((ansi.len(), tokens.len()), (30, 4));
    for case in ansi {
        let got = ansi_to_segments(text(case, "input"));
        assert_eq!(segments_json(&got), case["segments"], "{}", case["name"]);
    }
    for case in tokens {
        let got = tokens_to_segments(text(case, "input"));
        assert_eq!(segments_json(&got), case["segments"], "{}", case["name"]);
    }
}

#[test]
fn image_frames() {
    let golden = corpus("imagerender_golden");
    let modes = list(&golden, "modes");
    assert_eq!(modes.len(), 3);
    let (sgr, frames) = (list(&golden, "sgr"), list(&golden, "frames"));
    assert_eq!((sgr.len(), frames.len()), (5, 11));
    let mut compared = 0;
    for name in modes.iter().map(|m| m.as_str().unwrap()) {
        let mode: ColorMode = name.parse().unwrap();
        for case in sgr {
            let got = mode.sgr(rgb(&case["fg"]), rgb(&case["bg"]));
            assert_eq!(got, text(case, name), "{} in {name}", case["name"]);
        }
        for case in frames.iter().filter(|case| !case[name].is_null()) {
            let rows: Vec<Vec<[u8; 4]>> = serde_json::from_value(case["rows"].clone()).unwrap();
            let size = |key: &str| u32::try_from(case[key].as_u64().unwrap()).unwrap();
            let image = RgbaImage::from_fn(size("width"), size("height"), |x, y| {
                Rgba(rows[y as usize][x as usize])
            });
            let got = render_frame(&image, mode);
            assert_eq!(got, text(case, name), "{} in {name}", case["name"]);
            compared += 1;
        }
    }
    assert!(compared >= 11, "{compared} frames");
}

#[test]
fn styles_and_empty_rows() {
    let golden = corpus("emulator_golden");
    let styles = list(&golden, "styles");
    assert_eq!(styles.len(), 22);
    for case in styles {
        let (fg, bg, bold, underscore, reverse, blink, italics, strikethrough): (
            String,
            String,
            bool,
            bool,
            bool,
            bool,
            bool,
            bool,
        ) = serde_json::from_value(case["style"].clone()).unwrap();
        let style = Style {
            fg: fg.into(),
            bg: bg.into(),
            bold,
            underscore,
            reverse,
            blink,
            italics,
            strikethrough,
            // The shared pyte rendering corpus has eight fields. Worker-only
            // styles have their own split-input corpus.
            dim: false,
            concealed: false,
        };
        assert_eq!(style_to_sgr(&style), text(case, "sgr"), "{style:?}");
    }
    let blank = render_screen_lines(&Screen::new(3, 2), 3, 2);
    assert_eq!(json!(blank), golden["empty_rows"]);
}

/// A screen fed as a UTF-8 session's is: designations and SO/SI honoured.
fn session(record: &Value, output: &str) -> (Screen, Stream) {
    let size = |key: &str| record[key].as_i64().unwrap();
    let mut screen = Screen::new(size("cols"), size("rows"));
    let mut stream = Stream::new();
    stream.use_utf8 = false;
    stream.feed(&mut screen, output);
    (screen, stream)
}

fn snapshot(s: &Screen) -> String {
    screen_state_prefix(s)
        + &render_screen_lines(s, s.columns(), s.lines()).join("\n")
        + &screen_state_suffix(s, true)
}

fn wide_resume() -> Vec<Value> {
    let corpus = read("conformance/snapshot/wide_resume.json");
    let records = list(&corpus, "records").to_vec();
    assert_eq!(records.len(), 35);
    records
}

#[test]
fn wide_character_snapshots() {
    for record in wide_resume() {
        let (screen, _) = session(&record, text(&record, "stream"));
        assert_eq!(
            snapshot(&screen),
            text(&record, "ansi_screen"),
            "{}",
            record["name"]
        );
    }
}

/// A viewer painted from a snapshot taken between any two tokens and fed the
/// rest ends where one fed the whole stream does.
#[test]
fn wide_characters_resume_at_every_point() {
    let token = Regex::new(r"(?s)\x1b\[[0-?]*[ -/]*[@-~]|\x1b[()][0-9A-Za-z]|\x1b.|.").unwrap();
    let state = |mut s: Screen| (s.display(), s.cursor().x, s.cursor().y, snapshot(&s));
    let mut points = 0;
    for record in wide_resume() {
        let stream = text(&record, "stream");
        let want = state(session(&record, stream).0);
        let ends = token.find_iter(stream).map(|m| m.end());
        for split in std::iter::once(0).chain(ends) {
            let (before, after) = stream.split_at(split);
            let painted = snapshot(&session(&record, before).0).replace('\n', "\r\n");
            let (mut viewer, mut stream) = session(&record, &painted);
            stream.feed(&mut viewer, after);
            assert_eq!(state(viewer), want, "{} at {split}", record["name"]);
            points += 1;
        }
    }
    assert!(points > 300, "{points} points");
}
