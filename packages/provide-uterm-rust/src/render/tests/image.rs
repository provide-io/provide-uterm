// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::Cursor;

use ::image::codecs::gif::GifEncoder;
use ::image::{Delay, Frame, ImageFormat, Rgba, RgbaImage};
use serde_json::json;

use crate::render::image::{resample, Renderer};
use crate::render::*;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn solid(w: u32, h: u32, color: [u8; 4]) -> RgbaImage {
    RgbaImage::from_pixel(w, h, Rgba(color))
}

fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    // JPEG has no alpha channel.
    let rgb = ::image::DynamicImage::ImageRgba8(image.clone()).to_rgb8();
    rgb.write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// A GIF of the given frames.
fn gif(frames: &[RgbaImage], delay_ms: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let delay = Delay::from_numer_denom_ms(delay_ms, 1);
    let frames = frames
        .iter()
        .map(|image| Frame::from_parts(image.clone(), 0, 0, delay));
    GifEncoder::new(&mut out).encode_frames(frames).unwrap();
    out
}

#[test]
fn half_blocks() {
    let mut image = solid(2, 2, RED);
    image.put_pixel(0, 1, Rgba(BLUE));
    image.put_pixel(1, 1, Rgba(BLUE));
    assert_eq!(
        render_frame(&image, ColorMode::Truecolor),
        "\x1b[H\x1b[38;2;0;0;255;48;2;255;0;0m▄▄\x1b[0m\r\n"
    );
}

#[test]
fn odd_height_and_transparency() {
    assert_eq!(
        render_frame(&solid(1, 1, [200, 100, 50, 255]), ColorMode::Truecolor),
        "\x1b[H\x1b[38;2;0;0;0;48;2;200;100;50m▄\x1b[0m\r\n"
    );
    assert_eq!(
        render_frame(&solid(1, 2, [255, 255, 255, 10]), ColorMode::Truecolor),
        "\x1b[H\x1b[38;2;0;0;0;48;2;0;0;0m▄\x1b[0m\r\n"
    );
}

#[test]
fn colors_that_quantize_alike_share_one_sequence() {
    let mut image = solid(2, 1, RED);
    image.put_pixel(1, 0, Rgba([254, 0, 0, 255]));
    assert_eq!(
        render_frame(&image, ColorMode::Ansi16),
        "\x1b[H\x1b[30;41m▄▄\x1b[0m\r\n"
    );
}

#[test]
fn still_images_in_every_format() {
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::Gif,
        ImageFormat::WebP,
        ImageFormat::Bmp,
        ImageFormat::Tiff,
    ] {
        let data = encode(&solid(8, 8, [255, 255, 255, 255]), format);
        let got = image_to_ansi_frames(&data, 4, 2, ColorMode::Truecolor).unwrap();
        assert_eq!(got.frames.len(), 1, "{format:?}");
        assert!(got.fps.abs() < f64::EPSILON, "{format:?}");
        let row = "\x1b[38;2;255;255;255;48;2;255;255;255m▄▄▄▄\x1b[0m\r\n";
        assert_eq!(got.frames[0], format!("\x1b[H{row}{row}"), "{format:?}");
    }
}

#[test]
fn default_size() {
    let data = encode(&solid(8, 8, RED), ImageFormat::Png);
    let got = image_to_ansi_frames(&data, DEFAULT_COLS, DEFAULT_ROWS, ColorMode::Ansi16).unwrap();
    assert_eq!(got.frames[0].matches("\r\n").count(), 24);
    assert_eq!(got.frames[0].matches('▄').count(), 24 * 80);
}

#[test]
fn animated_gif() {
    let frames = [solid(4, 4, RED), solid(4, 4, BLUE)];
    let got = image_to_ansi_frames(&gif(&frames, 100), 4, 2, ColorMode::Xterm256).unwrap();
    assert_eq!(got.frames.len(), 2);
    assert!((got.fps - 10.0).abs() < f64::EPSILON);
    let got = image_to_ansi_frames(&gif(&frames, 0), 2, 1, ColorMode::Ansi16).unwrap();
    assert!(got.fps.abs() < f64::EPSILON);
    // One frame has a speed as well, as in the reference.
    let got = image_to_ansi_frames(&gif(&frames[..1], 100), 2, 1, ColorMode::Ansi16).unwrap();
    assert!(got.frames.len() == 1 && (got.fps - 10.0).abs() < f64::EPSILON);
}

/// An 8x8 red frame, then a 2x2 blue one at the origin, disposal "keep".
const PARTIAL_GIF: &str = "47494638396108000800810000000000ff00000000ff00000021ff0b4e45545343415045322e30030100000021f90404\
    0a0000002c00000000080008000002078c8fa9cbed5d000021f904040a0000002c00000000020002000002029455003b";

/// A frame smaller than the canvas is drawn over the frames before it. The
/// expected frame is recorded from Python.
#[test]
fn partial_gif_frames_are_composed() {
    let data = hex::decode(PARTIAL_GIF).unwrap();
    let got = image_to_ansi_frames(&data, 8, 4, ColorMode::Ansi16).unwrap();
    assert!((got.fps - 10.0).abs() < f64::EPSILON);
    assert_eq!(
        got.frames[1],
        format!(
            "\x1b[H\x1b[34;44m▄▄\x1b[31;41m▄▄▄▄▄▄\x1b[0m\r\n{}",
            "\x1b[31;41m▄▄▄▄▄▄▄▄\x1b[0m\r\n".repeat(3)
        )
    );
}

#[test]
fn invalid_input() {
    let render = |data: &[u8], cols, rows| {
        image_to_ansi_frames(data, cols, rows, ColorMode::Truecolor)
            .unwrap_err()
            .to_string()
    };
    assert!(matches!(
        image_to_ansi_frames(b"not an image", 4, 2, ColorMode::Truecolor),
        Err(ImageError::Decode(_))
    ));
    let png = encode(&solid(2, 2, RED), ImageFormat::Png);
    for (cols, rows) in [(0, 2), (4, -1), (1001, 2), (4, 501), (i64::MAX, i64::MIN)] {
        assert_eq!(
            render(&png, cols, rows),
            format!("size {cols}x{rows} is outside 1x1 to 1000x500")
        );
    }
    // A GIF whose trailer comes before any frame: found by fuzzing.
    let gif = hex::decode(PARTIAL_GIF).unwrap();
    let no_frames = [&gif[..44], b"\x3b"].concat();
    assert_eq!(render(&no_frames, 4, 2), "image has no frames");
    // Truncated in the pixel data.
    render(&png[..png.len() - 20], 4, 2);
}

/// Refused from the header alone: the pixels are never allocated.
#[test]
fn oversized_images_are_refused() {
    // A BMP header declaring 60000x60000 24-bit pixels.
    let mut bmp = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
    bmp.extend(60_000_i32.to_le_bytes());
    bmp.extend(60_000_i32.to_le_bytes());
    bmp.extend([1, 0, 24, 0]);
    bmp.extend([0; 24 + 64]);
    assert!(image_to_ansi_frames(&bmp, 4, 2, ColorMode::Truecolor).is_err());
    // GIF headers declaring 65535x65535 and a pixel too many to a side.
    let gif = gif(&[solid(2, 2, RED)], 10);
    for size in [[0xff; 4], [0x01, 0x20, 1, 0], [1, 0, 0x01, 0x20]] {
        let mut gif = gif.clone();
        gif[6..10].copy_from_slice(&size);
        assert!(matches!(
            image_to_ansi_frames(&gif, 4, 2, ColorMode::Truecolor),
            Err(ImageError::TooLarge)
        ));
    }
}

#[test]
fn oversized_animations_are_refused() {
    let frames = vec![solid(1, 1, RED); MAX_IMAGE_FRAMES + 1];
    let render = |n: usize, cols, rows| {
        image_to_ansi_frames(&gif(&frames[..n], 10), cols, rows, ColorMode::Ansi16)
    };
    assert_eq!(render(MAX_IMAGE_FRAMES, 1, 1).unwrap().frames.len(), 2000);
    assert!(matches!(
        render(MAX_IMAGE_FRAMES + 1, 1, 1),
        Err(ImageError::TooLarge)
    ));
    let render_with = |pixels, bytes| {
        let mut renderer = Renderer::new(1, 1, ColorMode::Ansi16);
        (renderer.pixels, renderer.chars) = (pixels, bytes);
        renderer.push(&solid(1, 1, RED))
    };
    render_with(MAX_IMAGE_PIXELS - 1, 0).unwrap();
    render_with(MAX_IMAGE_PIXELS, 0).unwrap_err();
    render_with(0, MAX_IMAGE_OUTPUT_CHARS).unwrap_err();
}

#[test]
fn gradient() {
    let mut image = solid(2, 1, [0, 0, 0, 255]);
    image.put_pixel(1, 0, Rgba([255; 4]));
    let out = resample(&image, 4, 1);
    let reds: Vec<u8> = out.pixels().map(|p| p.0[0]).collect();
    assert!(reds.is_sorted(), "{reds:?}");
    assert!(reds[0] < 64 && reds[3] > 192, "{reds:?}");
}

/// Pillow 13's `resize((4, 4), LANCZOS)` of the same image, recorded.
#[test]
fn resampling_is_close_to_pillow() {
    let image = RgbaImage::from_fn(16, 8, |x, y| {
        let channel = |n: u32| u8::try_from(n % 256).unwrap();
        Rgba([channel(x * 16), channel(y * 32), channel(x * y * 5), 255])
    });
    let want: [[u8; 3]; 16] = [
        [24, 16, 4],
        [86, 16, 14],
        [154, 16, 22],
        [216, 16, 35],
        [24, 78, 19],
        [86, 78, 64],
        [154, 78, 126],
        [216, 78, 162],
        [24, 146, 32],
        [86, 146, 131],
        [154, 146, 181],
        [216, 146, 91],
        [24, 208, 50],
        [86, 208, 175],
        [154, 208, 102],
        [216, 208, 137],
    ];
    for (got, want) in resample(&image, 4, 4).pixels().zip(want) {
        for (g, w) in got.0.iter().zip(want) {
            assert!(g.abs_diff(w) <= 1, "{got:?} {want:?}");
        }
    }
}

#[test]
fn a_transparent_pixel_does_not_bleed() {
    let mut image = solid(8, 8, [0, 200, 0, 255]);
    for y in 0..8 {
        for x in 0..4 {
            image.put_pixel(x, y, Rgba([255, 0, 255, 0]));
        }
    }
    for Rgba([r, _, b, _]) in resample(&image, 3, 3).pixels() {
        assert_eq!((*r, *b), (0, 0));
    }
}

/// The two colours of every cell of a frame.
fn cells(frame: &str) -> Vec<Vec<u8>> {
    let (mut cells, mut colours) = (Vec::new(), Vec::new());
    for part in frame.split_inclusive(['m', '\u{2584}']) {
        if let Some((_, sgr)) = part.split_once("\x1b[38;2;") {
            let numbers = sgr.trim_end_matches('m').replace("48;2;", "");
            colours = numbers.split(';').map(|n| n.parse().unwrap()).collect();
        } else if part.ends_with('\u{2584}') {
            cells.push(colours.clone());
        }
    }
    cells
}

/// What is refused of a picture, and the colours, number and speed of its frames.
#[test]
fn pictures_are_read_as_by_the_reference() {
    use base64::Engine as _;

    /// Its library rounds otherwise where transparent frames lie over each other.
    const ROUNDED: u8 = 1;
    const CORPUS: &str = include_str!("../../../../provide-uterm-ts/testdata/photos_golden.json");

    let corpus: serde_json::Value = serde_json::from_str(CORPUS).unwrap();
    let size = |key: &str| corpus[key].as_i64().unwrap();
    let rows = corpus["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 64);
    let mut differ = Vec::new();
    for row in rows {
        let data = base64::engine::general_purpose::STANDARD
            .decode(row["data"].as_str().unwrap())
            .unwrap();
        let mode = ColorMode::Truecolor;
        let read = image_to_ansi_frames(&data, size("width"), size("height") / 2, mode);
        let (drawn, fps) = read.ok().map(|a| (a.frames, a.fps)).unzip();
        let is_near = |got: &String, want: &serde_json::Value| {
            let (got, want) = (cells(got), cells(want.as_str().unwrap()));
            let pairs = got.iter().flatten().zip(want.iter().flatten());
            got.len() == want.len()
                && got[0].len() == 6
                && pairs.into_iter().all(|(a, b)| a.abs_diff(*b) <= ROUNDED)
        };
        let moves = row["name"].as_str().unwrap().starts_with("moving");
        let is_same = match (&drawn, row["drawn"].as_array()) {
            (Some(got), Some(want)) if moves => {
                got.len() == want.len() && got.iter().zip(want).all(|(a, b)| is_near(a, b))
            }
            (got, _) => json!(got) == row["drawn"],
        };
        if !is_same || json!(fps) != row["fps"] {
            differ.push(format!("{}: at {fps:?}", row["name"]));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}
