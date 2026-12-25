// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;
use serde_json::Value;

use super::network::serve;
use super::*;

const HEADER: &str = r#"{"version": 2, "width": 80}"#;

/// Recordings, their speed, and the frames Python's `cast` cuts them into.
const RECORDED: &str = r#"[
    ["two bursts", 15, "{\"version\": 2, \"width\": 80}\n[0.0,\"o\",\"a\"]\n[0.05,\"o\",\"b\"]\n[0.2,\"o\",\"c\"]\n", ["\u001b[2J\u001b[H", "ab", "", "", "c"]],
    ["delayed start", 5, "{\"version\": 2, \"width\": 80}\n[1.0,\"o\",\"x\"]\n[1.5,\"o\",\"y\"]\n[2.0,\"i\",\"no\"]\n", ["\u001b[2J\u001b[H", "x", "", "y"]],
    ["out of order", 10, "{\"version\": 2, \"width\": 80}\n[5.0,\"o\",\"big\"]\n[0.0,\"o\",\"small\"]\n", ["\u001b[2J\u001b[H", "bigsmall"]],
    ["odd values", 10, "{\"version\": 2.0}\r\n[\"0.1\",\"o\",5]\r\n[true,\"o\",null]\r\n[\"x\",\"o\",\"skipped\"]\r\n[1.2,\"o\",[1,\"a\",{\"b\":1.50}]]\r\nBROKEN\r\n\r\n{\"not\":\"a list\"}\r\n[1]\r\n", ["\u001b[2J\u001b[H", "5", "", "", "", "", "", "", "", "", "None", "[1, 'a', {'b': 1.5}]", ""]],
    ["whole seconds", 1, "{\"version\": 2, \"width\": 80}\n[0,\"o\",\"a\"]\n[3,\"o\",\"b\"]\n", ["\u001b[2J\u001b[H", "a", "", "", "b"]],
    ["rounding", 15, "{\"version\": 2, \"width\": 80}\n[0.4,\"o\",\"a\"]\n[0.6,\"o\",\"b\"]\n[0.7333333333333333,\"o\",\"c\"]\n", ["\u001b[2J\u001b[H", "a", "", "", "b", "", "c"]]
]"#;

#[test]
fn frames_match_python() {
    let cases: Vec<(String, f64, String, Vec<String>)> = serde_json::from_str(RECORDED).unwrap();
    assert_eq!(cases.len(), 6);
    for (name, fps, text, frames) in cases {
        assert_eq!(parse_cast(&text, fps).unwrap(), frames, "{name}");
    }
}

/// The messages but the JSON parser's own are recorded from Python.
#[test]
fn unplayable_recordings() {
    let with = |events: &str| format!("{HEADER}\n{events}");
    let cases = [
        (String::new(), "empty cast file"),
        (" \r\n\n".to_owned(), "empty cast file"),
        (
            "NOT JSON\n".to_owned(),
            "invalid cast header: expected value at line 1 column 1",
        ),
        (
            "[1]".to_owned(),
            "invalid cast header: header is not an object",
        ),
        (
            r#"{"version": 1}"#.to_owned(),
            "unsupported asciicast version: 1",
        ),
        ("{}".to_owned(), "unsupported asciicast version: None"),
        (
            r#"{"version": "2"}"#.to_owned(),
            "unsupported asciicast version: 2",
        ),
        (with(""), "no output events in cast file"),
        (with(r#"[0.5,"i","key"]"#), "no output events in cast file"),
        (
            with(r#"["notanum","o","x"]"#),
            "no output events in cast file",
        ),
        (with(r#"["nan","o","x"]"#), "no output events in cast file"),
        (with(r#"["inf","o","x"]"#), "no output events in cast file"),
        (with(r#"[null,"o","x"]"#), "no output events in cast file"),
        (with(r#"[0,"o",""]"#), "cast file has no displayable output"),
        // Python and Go both allocate a slot for every frame up to this one.
        (
            with(r#"[1e300,"o","x"]"#),
            "cast file is too long (more than 1000000 frames)",
        ),
    ];
    for (text, want) in cases {
        let error = parse_cast(&text, DEFAULT_CAST_FPS).unwrap_err();
        assert_eq!(error.to_string(), want, "{text:?}");
    }
    let one = with(r#"[1,"o","x"]"#);
    for fps in [0.0, -1.0, f64::NAN, f64::INFINITY, MAX_FPS + 1.0] {
        assert_eq!(parse_cast(&one, fps), Err(CastError::InvalidFps));
    }
    assert!(parse_cast(&one, f64::MIN_POSITIVE).is_ok());
}

/// A time before the start is the start. (Python's index wraps around.)
#[test]
fn negative_times() {
    let text = format!("{HEADER}\n[-1.0,\"o\",\"neg\"]\n[1,\"o\",\"x\"]");
    let frames = parse_cast(&text, 1.0).unwrap();
    assert_eq!(frames, [CLEAR_SCREEN, "neg", "x"]);
}

#[tokio::test]
async fn cast_plays_a_recording() {
    let text = format!("{HEADER}\n[0,\"o\",\"hello \"]\n[2,\"o\",\"world\"]");
    let d = CommandDispatcher::default();
    let (url, _server) = serve("200 OK", text.as_bytes());
    let played = animation(&d, &format!("cast {url}")).await;
    assert_eq!(played.frames.len(), 32);
    assert_eq!((played.fps, played.looped), (15.0, false));
    let (url, _server) = serve("200 OK", text.as_bytes());
    let played = animation(&d, &format!("cast --loop --fps 0.5 {url}")).await;
    assert_eq!(played.frames, [CLEAR_SCREEN, "hello ", "world"]);
    assert_eq!((played.fps, played.looped), (0.5, true));
}

#[tokio::test]
async fn bad_flags() {
    let d = CommandDispatcher::default();
    let render = "usage: render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] \
                  [--loop] <url>";
    let cast = "usage: cast [--fps N] [--loop] <url>";
    for (line, want) in [
        ("cast", cast),
        ("cast --loop", cast),
        ("cast --fps", "unknown flag: --fps"),
        ("cast --cols 5 x", "unknown flag: --cols"),
        ("cast --bogus file:///x", "unknown flag: --bogus"),
        ("cast --fps abc file:///x", "invalid --fps value: abc"),
        ("cast --fps 0 file:///x", "invalid --fps value: 0"),
        ("cast --fps -5 file:///x", "invalid --fps value: -5"),
        ("cast --fps nan file:///x", "invalid --fps value: nan"),
        ("cast --fps 1e18 file:///x", "invalid --fps value: 1e18"),
        ("render", render),
        ("render --loop", render),
        ("render --mode", "unknown flag: --mode"),
        ("render --bogus-flag x", "unknown flag: --bogus-flag"),
        (
            "render --mode rainbow x",
            "unknown mode 'rainbow' (use truecolor, 256, or 16)",
        ),
        ("render --cols abc x", "invalid --cols value: abc"),
        ("render --rows 1.5 x", "invalid --rows value: 1.5"),
        ("render --fps inf x", "invalid --fps value: inf"),
    ] {
        assert_eq!(run(&d, line).await, error_msg(want), "{line}");
    }
}

/// The render tests' image: 4x4, red.
pub(super) fn png() -> Vec<u8> {
    let image = ::image::RgbImage::from_pixel(4, 4, ::image::Rgb([255, 0, 0]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, ::image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn gif(frames: usize) -> Vec<u8> {
    use ::image::{codecs::gif::GifEncoder, Delay, Frame, Rgba, RgbaImage};
    let frame = |i: usize| {
        let red = u8::try_from(100 * i).unwrap();
        let image = RgbaImage::from_pixel(4, 4, Rgba([red, 0, 0, 255]));
        Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(100, 1))
    };
    let mut out = Vec::new();
    let encoded = GifEncoder::new(&mut out).encode_frames((0..frames).map(frame));
    encoded.unwrap();
    out
}

#[tokio::test]
async fn render_images() {
    let d = CommandDispatcher::default();
    for (flags, want) in [
        (
            "--cols 2 --rows 1",
            "\x1b[H\x1b[38;2;255;0;0;48;2;255;0;0m▄▄\x1b[0m\r\n",
        ),
        ("--mode 256", "38;5;196"),
        ("--mode 16", "\x1b[31;41m"),
    ] {
        let (url, _server) = serve("200 OK", &png());
        let got = run(&d, &format!("render {flags} {url}")).await;
        assert!(got.contains(want), "{flags}: {got}");
    }
    let (url, _server) = serve("200 OK", &gif(3));
    let played = animation(&d, &format!("render {url}")).await;
    assert_eq!(
        (played.frames.len(), played.fps, played.looped),
        (3, 10.0, false)
    );
    let (url, _server) = serve("200 OK", &gif(3));
    let played = animation(&d, &format!("render --fps 5 --loop {url}")).await;
    assert_eq!((played.fps, played.looped), (5.0, true));

    let (url, _server) = serve("200 OK", b"not an image at all");
    let got = run(&d, &format!("render {url}")).await;
    assert!(got.contains("cannot decode image: "), "{got}");
}

proptest! {
    #[test]
    fn cast_keeps_all_output_in_bounds(
        events in prop::collection::vec((-10.0..100.0_f64, "[a-z]{0,3}"), 1..20),
        fps in 0.01..MAX_FPS,
    ) {
        let lines = events.iter().map(|(time, data)| {
            Value::from(vec![Value::from(*time), "o".into(), data.as_str().into()]).to_string()
        });
        let text = std::iter::once(HEADER.to_owned()).chain(lines).collect::<Vec<_>>().join("\n");
        let written: usize = events.iter().map(|(_, data)| data.len()).sum();
        match parse_cast(&text, fps) {
            Ok(frames) => {
                prop_assert!(frames.len() <= MAX_CAST_FRAMES as usize + 1);
                prop_assert_eq!(&frames[0], CLEAR_SCREEN);
                prop_assert_eq!(frames[1..].iter().map(String::len).sum::<usize>(), written);
            }
            Err(error) => {
                prop_assert_eq!(error, CastError::NoOutput);
                prop_assert_eq!(written, 0);
            }
        }
    }

    #[test]
    fn cast_never_panics(lines in prop::collection::vec("\\PC{0,20}", 0..6), fps in any::<f64>()) {
        let text = format!("{HEADER}\n{}", lines.join("\n"));
        prop_assert!(parse_cast(&text, fps).is_err());
        prop_assert!(parse_cast(&lines.join("\n"), 1.0).is_err());
    }
}
