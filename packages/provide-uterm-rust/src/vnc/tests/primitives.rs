// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Encoders, the tracker, authentication and wire reads.

use std::io::ErrorKind;
use std::time::Duration;

use proptest::prelude::*;
use tokio::io::AsyncWriteExt;

use super::super::auth::VncPassword;
use super::super::rfb::{
    encode_key_event, encode_pointer_event, encode_set_encodings, encode_set_pixel_format,
    encode_update_request, parse_server_init, Rect,
};
use super::super::wire::{self, Wire, STALL_TIMEOUT, WRITE_TIMEOUT};
use super::super::{
    FramebufferTracker, PolicyEngine, StrictPolicyEngine, VncError, MAX_RFB_DIMENSION,
};
use super::support::server_init;

#[test]
fn can_inject_alias() {
    let inject = |lease, role| StrictPolicyEngine.can_inject("session123", lease, "bob", role);
    assert!(inject("lease456", "viewer").is_err());
    assert!(inject("lease456", "operator").is_ok());
    assert!(inject("", "operator").is_err());
}

#[test]
fn pointer_event() {
    assert_eq!(encode_pointer_event(10, 20, 1), [5, 1, 0, 10, 0, 20]);
    assert_eq!(encode_pointer_event(-1, 70000, 0), [5, 0, 0, 0, 255, 255]);
    assert_eq!(encode_pointer_event(70000, -1, 0), [5, 0, 255, 255, 0, 0]);
}

#[test]
fn key_event() {
    assert_eq!(encode_key_event(0xff0d, true), [4, 1, 0, 0, 0, 0, 0xff, 13]);
    assert_eq!(encode_key_event(0x41, false), [4, 0, 0, 0, 0, 0, 0, 0x41]);
}

#[test]
fn setup_messages() {
    assert_eq!(
        encode_set_pixel_format(false, [16, 8, 0]),
        [0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]
    );
    assert_eq!(
        encode_set_encodings([0, 1]),
        [2, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        encode_update_request((800, 600), false),
        [3, 0, 0, 0, 0, 0, 3, 32, 2, 88]
    );
    assert_eq!(encode_update_request((800, 600), true)[1], 1);
}

#[test]
fn tracker_draws_and_copies() {
    let mut tracker = FramebufferTracker::new(100, 100).unwrap();
    tracker
        .apply_raw_update(10, 10, 2, 2, &[255, 0, 0, 255].repeat(4))
        .unwrap();
    let image = tracker.image();
    let at = |x: usize, y: usize| &image.pixels()[(y * 100 + x) * 4..][..4];
    assert_eq!(at(11, 11), [255, 0, 0, 255]);
    assert_eq!(at(12, 11), [0; 4]);
    // A copy, not a view.
    tracker.apply_raw_update(10, 10, 1, 1, &[1; 4]).unwrap();
    assert_eq!(at(10, 10), [255, 0, 0, 255]);
}

#[test]
fn tracker_refusals() {
    let mut tracker = FramebufferTracker::new(100, 100).unwrap();
    let mut error = |w, h, len: usize| {
        let err = tracker.apply_raw_update(10, 10, w, h, &vec![0; len]);
        err.unwrap_err().to_string()
    };
    assert_eq!(
        error(2, 2, 4),
        "invalid pixel buffer size: expected 16, got 4"
    );
    assert_eq!(error(-2, 2, 0), "invalid dimensions: w=-2, h=2");
    assert!(error(i64::MAX, i64::MAX, 0).contains("invalid dimensions"));
    for (w, h) in [(0, 1), (1, 0), (-1, 1), (8193, 1), (1, i64::MAX)] {
        assert!(FramebufferTracker::new(w, h).is_err());
    }
}

#[test]
fn server_init_is_validated() {
    let parse = |w, h, name: u32| {
        let mut raw: [u8; 24] = server_init(w, h, b"").try_into().unwrap();
        raw[20..].copy_from_slice(&name.to_be_bytes());
        parse_server_init(&raw).map_err(|err| err.to_string())
    };
    let max = u16::try_from(MAX_RFB_DIMENSION).unwrap();
    assert_eq!(parse(max, 1, 4096), Ok(((8192, 1), 4096)));
    for (w, h) in [(0, 480), (640, 0), (max + 1, 480), (640, 60000)] {
        assert!(parse(w, h, 0).unwrap_err().contains("out of range"));
    }
    assert!(parse(64, 64, 4097).unwrap_err().contains("name too long"));
}

/// Expected values: OpenSSL `enc -des-ede3 -nopad` with the bit-reversed key
/// given three times, which is single DES, over bytes 0..16.
#[test]
fn vnc_password_answers_a_challenge() {
    let mut challenge = [0; 16];
    for (i, byte) in (0..).zip(&mut challenge) {
        *byte = i;
    }
    for (password, want) in [
        ("password", "b866924125c8eebb9debc1db61c538e2"), // pragma: allowlist secret
        ("abc", "9c22b4f2088c3465a1562c4b9d6edb04"),      // pragma: allowlist secret
        ("longer-than-eight", "d7f5512dcd81e076eaf94d16cb29ec75"), // pragma: allowlist secret
        ("longer-t", "d7f5512dcd81e076eaf94d16cb29ec75"), // pragma: allowlist secret
    ] {
        let password = VncPassword::new(password.as_bytes());
        assert_eq!(hex::encode(password.respond(challenge)), want);
        assert_eq!(format!("{password:?}"), "VncPassword(<redacted>)");
    }
}

#[tokio::test]
async fn reads_are_exact() {
    let mut wire = Wire(&b"abcdefgh"[..]);
    assert_eq!(wire.next_message().await.unwrap(), Some(b'a'));
    assert_eq!(wire.array().await.unwrap(), *b"bc");
    wire.skip(2).await.unwrap();
    assert_eq!(wire.bytes(3).await.unwrap(), b"fgh");
    assert_eq!(wire.next_message().await.unwrap(), None);
    assert_eq!(wire.bytes(0).await.unwrap().len(), 0);
    wire.skip(0).await.unwrap();
    // A huge claim fails for want of bytes, not of memory.
    let err = wire.bytes(usize::MAX).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_message_times_out_but_an_idle_stream_does_not() {
    let (mut peer, stream) = tokio::io::duplex(16);
    let mut wire = Wire(stream);
    let idle = tokio::time::timeout(STALL_TIMEOUT * 10, wire.next_message()).await;
    assert!(idle.is_err(), "still waiting");
    peer.write_all(b"x").await.unwrap();
    let err = wire.array::<2>().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
}

#[tokio::test(start_paused = true)]
async fn an_unread_write_times_out() {
    let (_peer, mut stream) = tokio::io::duplex(1);
    let before = tokio::time::Instant::now();
    let err = wire::send(&mut stream, b"xyz", "step").await.unwrap_err();
    assert!(matches!(err, VncError::Timeout("step")));
    assert!(before.elapsed() < WRITE_TIMEOUT + Duration::from_secs(1));
}

/// The clipping a pixel at a time, to hold the row copies to.
fn draw_slowly(side: (i64, i64), at: (i64, i64), size: (i64, i64), pixels: &[u8]) -> Vec<u8> {
    let mut screen = vec![0; usize::try_from(side.0 * side.1 * 4).unwrap()];
    for row in 0..size.1 {
        for col in 0..size.0 {
            let (x, y) = (at.0 + col, at.1 + row);
            if (0..side.0).contains(&x) && (0..side.1).contains(&y) {
                let to = usize::try_from((y * side.0 + x) * 4).unwrap();
                let from = usize::try_from((row * size.0 + col) * 4).unwrap();
                screen[to..to + 4].copy_from_slice(&pixels[from..from + 4]);
            }
        }
    }
    screen
}

proptest! {
    #[test]
    fn tracker_clips(
        side in (1..9_i64, 1..9_i64),
        at in (-9..12_i64, -9..12_i64),
        size in (0..9_i64, 0..9_i64),
        pixels in proptest::collection::vec(any::<u8>(), 256),
    ) {
        let mut tracker = FramebufferTracker::new(side.0, side.1).unwrap();
        tracker.apply_raw_update(at.0, at.1, size.0, size.1, &pixels).unwrap();
        let image = tracker.image();
        prop_assert_eq!(image.pixels(), draw_slowly(side, at, size, &pixels));
    }

    #[test]
    fn tracker_is_total(x: i64, y: i64, w: i64, h: i64, pixels: Vec<u8>) {
        let mut tracker = FramebufferTracker::new(3, 3).unwrap();
        let _ = tracker.apply_raw_update(x, y, w, h, &pixels);
        prop_assert_eq!(tracker.image().pixels().len(), 36);
    }

    #[test]
    fn rect_round_trips(x: u16, y: u16, w: u16, h: u16, encoding: i32) {
        let raw = super::support::rect([x, y, w, h], encoding);
        let rect = Rect::parse(raw.try_into().unwrap());
        prop_assert_eq!(rect, Rect { x, y, w, h, encoding });
        if rect.check_inside((8192, 8192)).is_ok() {
            prop_assert!(rect.byte_len() <= 8192 * 8192 * 4);
        }
    }

    #[test]
    fn server_init_is_total(raw: [u8; 24]) {
        if let Ok(((w, h), name)) = parse_server_init(&raw) {
            prop_assert!((1..=8192).contains(&w) && (1..=8192).contains(&h) && name <= 4096);
        }
    }

    #[test]
    fn input_events_decode_to_what_was_encoded(x: i64, y: i64, mask: u8, key: u32, down: bool) {
        let [kind, got_mask, x0, x1, y0, y1] = encode_pointer_event(x, y, mask);
        let clamp = |v: i64| u16::try_from(v.clamp(0, 65535)).unwrap();
        prop_assert_eq!((kind, got_mask), (5, mask));
        prop_assert_eq!(u16::from_be_bytes([x0, x1]), clamp(x));
        prop_assert_eq!(u16::from_be_bytes([y0, y1]), clamp(y));
        let [kind, got_down, 0, 0, sym @ ..] = encode_key_event(key, down) else {
            panic!("padding is not zero");
        };
        prop_assert_eq!((kind, got_down), (4, u8::from(down)));
        prop_assert_eq!(u32::from_be_bytes(sym), key);
    }
}
