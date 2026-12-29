// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ports of the Go `gui` unit tests.

use std::io::Read;

use sha2::{Digest, Sha256};

use super::png::crc32;
use super::trees::{d_code_for_test, Deflator};
use super::zlibrle::{adler32, zlib_compress_rle, BitWriter, MIN_MATCH};
use super::*;

fn session(width: i64, height: i64) -> MemoryGraphicalSession {
    MemoryGraphicalSession::new(width, height)
}

fn shot(session: &dyn GraphicalSession) -> RgbaImage {
    session.screenshot().expect("screenshot")
}

fn inflate(stream: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(stream)
        .read_to_end(&mut out)
        .expect("inflates");
    out
}

#[test]
fn dimensions_and_clamping() {
    let s = shot(&session(32, 24));
    assert_eq!(
        (s.width(), s.height(), s.pixels().len()),
        (32, 24, 32 * 24 * 4)
    );
    let small = shot(&session(0, -5));
    assert_eq!((small.width(), small.height()), (1, 1));
    let big = shot(&session(100_000, 100_000));
    assert_eq!((big.width(), big.height()), (MAX_DIMENSION, MAX_DIMENSION));
}

#[test]
fn pointer_paints_white() {
    let s = session(4, 4);
    s.inject_pointer(1, 2, 1).expect("inject");
    let img = shot(&s);
    assert_eq!(img.pixels()[36..40], [255; 4]);
    assert_eq!(img.pixels()[..4], [0; 4]);
}

#[test]
fn pointer_no_op_cases() {
    for (x, y, mask) in [
        (1, 1, 0),
        (1, 1, 4),
        (-1, 1, 1),
        (1, -1, 1),
        (4, 1, 1),
        (1, 4, 1),
    ] {
        let s = session(4, 4);
        s.inject_pointer(x, y, mask).expect("inject");
        assert!(shot(&s).pixels().iter().all(|&b| b == 0), "{x},{y},{mask}");
    }
}

#[test]
fn keys_and_close_do_nothing() {
    let s = session(2, 2);
    s.inject_key(0xFF0D, true).expect("down");
    s.inject_key(0xFF0D, false).expect("up");
    assert!(shot(&s).pixels().iter().all(|&b| b == 0));
    s.close().expect("close");
}

#[test]
fn screenshot_is_detached() {
    let s = session(2, 2);
    let mut first = shot(&s);
    first.pixels_mut()[0] = 42;
    s.inject_pointer(0, 0, 1).expect("inject");
    assert_eq!(shot(&s).pixels()[0], 255);
    assert_eq!(first.pixels()[0], 42);
}

#[test]
fn encoder_rejects_unusable_input() {
    let four = [0u8; 4];
    for (width, height) in [(0, 1), (1, 0), (-1, 1), (1 << 32, 1)] {
        assert_eq!(
            encode_rgba(width, height, &four),
            Err(GuiError::InvalidDimensions)
        );
    }
    let huge = i64::from(u32::MAX);
    assert!(encode_rgba(huge, huge, &four).is_err());
    let short = encode_rgba(2, 2, &four).expect_err("short");
    assert_eq!(short.to_string(), "pixel buffer too short: need 16, got 4");
}

#[test]
fn encode_image_is_truecolour_with_alpha() {
    let image = RgbaImage::new(2, 2, Some([10, 20, 30, 255].repeat(4))).expect("image");
    assert_eq!(encode_image(&image).expect("encode")[25], 6);
}

#[test]
fn checksums() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
}

#[test]
fn d_code_spans_both_halves_of_the_alphabet() {
    for (dist, want) in [(0, 0), (1, 1), (4, 4)] {
        assert_eq!(d_code_for_test(dist).0, want);
    }
    for dist in [255, 256, 5000] {
        let (got, table) = d_code_for_test(dist);
        assert_eq!(got, table, "{dist}");
    }
}

/// Drives the paths the run-length matcher cannot reach: a distance beyond 1
/// with extra bits, by tallying symbols directly.
#[test]
fn block_round_trips_with_long_distances() {
    let original = b"the quick brown fox jumps over the lazy dog, and then does it again: ";
    let raw = original.repeat(2);
    let mut deflator = Deflator::new(BitWriter::with_header(&[0x78, 0x01]));
    for &c in original {
        deflator.tally(0, usize::from(c));
    }
    deflator.tally(original.len(), original.len() - MIN_MATCH);
    deflator.flush_block(&raw, true);
    let mut stream = deflator.into_output();
    stream.extend_from_slice(&adler32(&raw).to_be_bytes());
    assert_eq!(inflate(&stream), raw);
}

/// Sixteen adjacent literals share one code length, so `send_tree` emits a
/// repeat code. The reference is `CPython`'s zlib on
/// `bytes((97 + (i*7) % 16) for i in range(4096))`.
#[test]
fn dynamic_tree_with_equal_length_run() {
    let raw: Vec<u8> = (0..4096u32)
        .map(|i| 97 + ((i * 7) % 16).to_le_bytes()[0])
        .collect();
    let encoded = zlib_compress_rle(&raw);
    assert_eq!((encoded[2] >> 1) & 3, 2, "dynamic block");
    assert_eq!(encoded.len(), 2102);
    assert_eq!(
        hex::encode(Sha256::digest(&encoded)),
        "254c5524b4df48b5adec6aae33e0fbaafb927c17bd128ea38a4fb248988a9867" // pragma: allowlist secret
    );
}

const ZLIB_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/zlibrle_golden.json"
);

/// Rebuild one corpus input from its rule (see `gen_zlibrle_golden.py`).
fn corpus_input(lcg: &serde_json::Value, kind: &str, seed: u64, size: usize) -> Vec<u8> {
    let param = |key: &str| lcg[key].as_u64().expect("lcg parameter");
    let (mult, add, modulus) = (param("mult"), param("add"), param("mod"));
    let mut state = seed;
    let mut next = move || {
        state = (state * mult + add) % modulus;
        (state >> 16).to_le_bytes()[0]
    };
    let mut out = Vec::new();
    match kind {
        "zeros" => out.resize(size, 0),
        "noise" => out.resize_with(size, next),
        "runs" => {
            let mut lengths = [1, 2, 3, 4, 5, 257, 258, 259, 260, 7, 128]
                .into_iter()
                .cycle();
            while out.len() < size {
                let value = next();
                let length = lengths.next().unwrap_or(1);
                out.resize(out.len() + length, value);
            }
        }
        "sparse" => {
            while out.len() < size {
                let value = next();
                if value & 1 == 1 {
                    out.resize(out.len() + usize::from(value) * 4 + 3, 0);
                } else {
                    out.extend_from_slice(&[value, value]);
                }
            }
        }
        other => panic!("unknown kind {other}"),
    }
    out.truncate(size);
    out
}

#[test]
fn zlib_rle_matches_cpython_corpus() {
    let blob = std::fs::read_to_string(ZLIB_GOLDEN).expect("corpus");
    let golden: serde_json::Value = serde_json::from_str(&blob).expect("json");
    let cases = golden["cases"].as_array().expect("cases");
    assert_eq!(cases.len(), 44);
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let raw = corpus_input(
            &golden["lcg"],
            case["kind"].as_str().expect("kind"),
            case["seed"].as_u64().expect("seed"),
            usize::try_from(case["size"].as_u64().expect("size")).expect("size"),
        );
        if let Some(want) = case["raw_sha256"].as_str() {
            assert_eq!(hex::encode(Sha256::digest(&raw)), want, "{name} input");
        }
        let encoded = zlib_compress_rle(&raw);
        assert_eq!(
            Some(encoded.len() as u64),
            case["length"].as_u64(),
            "{name}"
        );
        let digest = hex::encode(Sha256::digest(&encoded));
        assert_eq!(Some(digest.as_str()), case["sha256"].as_str(), "{name}");
        assert_eq!(inflate(&encoded), raw, "{name}");
    }
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    /// Bytes with runs, so matches and literals both occur.
    fn runs() -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec((any::<u8>(), 1..600usize), 0..64).prop_map(|runs| {
            runs.into_iter()
                .flat_map(|(byte, n)| std::iter::repeat_n(byte, n))
                .collect()
        })
    }

    proptest! {
        #[test]
        fn zlib_round_trips(raw in prop_oneof![runs(), prop::collection::vec(any::<u8>(), 0..40_000)]) {
            prop_assert_eq!(inflate(&zlib_compress_rle(&raw)), raw);
        }

        #[test]
        fn encoding_never_panics(width in any::<i64>(), height in any::<i64>(), pixels in prop::collection::vec(any::<u8>(), 0..256)) {
            let _ = encode_rgba(width, height, &pixels);
            let _ = RgbaImage::new(width, height, Some(pixels));
        }

        #[test]
        fn pointer_stays_in_bounds(x in any::<i64>(), y in any::<i64>(), mask in any::<u8>()) {
            let s = session(8, 4);
            s.inject_pointer(x, y, mask).expect("inject");
            let lit = shot(&s).pixels().iter().filter(|&&b| b != 0).count();
            let inside = mask & 1 != 0 && (0..8).contains(&x) && (0..4).contains(&y);
            prop_assert_eq!(lit, if inside { 4 } else { 0 });
        }
    }
}
