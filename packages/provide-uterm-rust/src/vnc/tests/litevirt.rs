// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `LitevirtAiClient`, over scripted streams.

use std::sync::Arc;
use std::time::Duration;

use proptest::prelude::*;
use tokio::io::AsyncReadExt;

use super::super::{LitevirtAiClient, VncError};
use super::support::{handshake, raw_update, rect, update_header, Recorder};
use crate::gui::GraphicalSession;

const SECOND: Duration = Duration::from_secs(1);

fn client(script: Vec<u8>, writer: Recorder) -> LitevirtAiClient {
    LitevirtAiClient::from_transport(std::io::Cursor::new(script), writer).unwrap()
}

async fn run(script: Vec<u8>) -> String {
    let client = client(script, Recorder::new());
    client.run_handshake_and_loop().await.to_string()
}

fn after_handshake(messages: &[&[u8]]) -> Vec<u8> {
    [handshake(2, 2), messages.concat()].concat()
}

#[tokio::test]
async fn full_sequence() {
    let script = after_handshake(&[
        // The padding byte arrives as zero, as servers send it.
        &raw_update([0, 0, 2, 2], &[10, 20, 30, 0].repeat(4)),
        &[1, 0, 0, 0, 0, 1, 1, 2, 3, 4, 5, 6], // one colour map entry
        &[2],                                  // bell
        &[3, 0, 0, 0, 0, 0, 0, 3, b'a', b'b', b'c'],
        &raw_update([1, 1, 1, 1], &[40, 50, 60, 0]),
    ]);
    let writer = Recorder::new();
    let client = client(script, writer.clone());
    assert!(matches!(
        *client.run_handshake_and_loop().await,
        VncError::Closed
    ));
    // The handshake had completed, and that is what a waiter hears.
    client.wait_ready(SECOND).await.unwrap();

    let shot = client.screenshot().unwrap();
    assert_eq!((shot.width(), shot.height()), (2, 2));
    assert_eq!(shot.pixels()[..4], [10, 20, 30, 255], "opaque");
    assert_eq!(shot.pixels()[12..], [40, 50, 60, 255]);

    let sent = writer.messages();
    assert_eq!(sent[0], b"RFB 003.008\n");
    assert_eq!(sent[1..3], [[1], [1]]);
    let format = [
        0, 0, 0, 0, 32, 24, 1, 1, 0, 255, 0, 255, 0, 255, 24, 16, 8, 0, 0, 0,
    ];
    assert_eq!(sent[3], [&format[..], &[2, 0, 0, 1, 0, 0, 0, 0]].concat());
    assert_eq!(sent[4], [3, 0, 0, 0, 0, 0, 0, 2, 0, 2]);
    assert_eq!(sent[5..], [[3, 1, 0, 0, 0, 0, 0, 2, 0, 2]; 2]);
}

#[tokio::test]
async fn refusals() {
    let refuse = |tail: &[u8]| [b"RFB 003.008\n", tail].concat();
    let init = |name_len: u32| {
        let mut out = handshake(2, 2);
        out.truncate(out.len() - 4);
        out.extend(name_len.to_be_bytes());
        out
    };
    for (script, want) in [
        (b"XXX 003.008\n".to_vec(), "not an RFB server"),
        (refuse(b"\0\0\0\0\x05no\npe"), "connection failed: no\\npe"),
        (refuse(b"\0\0\0\x20\0"), "reason too long"),
        (refuse(b"\x01\x02"), "does not offer security type None"),
        (refuse(b"\x01\x01\0\0\0\x01"), "security rejected"),
        (handshake(0, 10), "dimensions out of range"),
        (handshake(10, 8193), "dimensions out of range"),
        (init(5000), "name too long"),
        (init(4), "rfb desktop name"),
        (after_handshake(&[&[99]]), "server message type: 99"),
        (
            after_handshake(&[&update_header(1), &rect([0, 0, 2, 2], 5)]),
            "encoding not negotiated: 5",
        ),
        (
            after_handshake(&[&update_header(1), &rect([0, 0, 5, 2], 0)]),
            "out of bounds",
        ),
        (
            after_handshake(&[&update_header(1), &rect([0, 0, 0, 2], 0)]),
            "out of bounds",
        ),
        (
            after_handshake(&[&raw_update([0, 0, 2, 2], &[0; 4])]),
            "rfb rectangle",
        ),
        (
            after_handshake(&[&[3, 0, 0, 0, 0, 16, 0, 1]]),
            "CutText too large",
        ),
    ] {
        let err = run(script).await;
        assert!(err.contains(want), "{err} / {want}");
    }
}

#[tokio::test]
async fn truncations() {
    let full = handshake(2, 2);
    for cut in 0..full.len() {
        run(full[..cut].to_vec()).await;
    }
    for (tail, want) in [
        (&[0][..], "server message"),
        (&[0, 0, 0, 1], "rfb rectangle"),
        (&[1], "server message"),
        (&[1, 0, 0, 0, 0, 2], "server message"),
        (&[3], "server message"),
        (&[3, 0, 0, 0, 0, 0, 0, 5], "server message"),
    ] {
        let err = run(after_handshake(&[tail])).await;
        assert!(err.contains(want), "{err}");
    }
    let reason = run(b"RFB 003.008\n\0\0\0\0\x05".to_vec()).await;
    assert!(reason.contains("refusal reason"), "{reason}");
}

#[tokio::test]
async fn write_failures() {
    let script = after_handshake(&[&raw_update([0, 0, 2, 2], &[0; 16])]);
    for allowed in 0..=5 {
        let client = client(script.clone(), Recorder::failing_after(allowed));
        let err = client.run_handshake_and_loop().await.to_string();
        assert!(err.contains("write refused"), "{allowed}: {err}");
    }
}

#[tokio::test]
async fn a_failed_handshake_reaches_the_waiter() {
    let client = client(b"XXX 003.008\n".to_vec(), Recorder::new());
    let reason = client.run_handshake_and_loop().await;
    let Err(VncError::Session(heard)) = client.wait_ready(SECOND).await else {
        panic!("no failure published");
    };
    assert!(Arc::ptr_eq(&heard, &reason));
    // The transport is spent, and saying so does not replace the outcome.
    let again = client.run_handshake_and_loop().await;
    assert!(matches!(*again, VncError::AlreadyRunning));
    assert!(client.inject_key(1, true).is_err());
}

#[tokio::test(start_paused = true)]
async fn waiting_is_bounded_and_close_ends_a_silent_handshake() {
    let (_peer, stream) = tokio::io::duplex(64);
    let (reader, writer) = tokio::io::split(stream);
    let client = LitevirtAiClient::from_transport(reader, writer).unwrap();
    // A blank default screen until the server says otherwise.
    let shot = client.screenshot().unwrap();
    assert_eq!((shot.width(), shot.height()), (1920, 1080));

    let waited = client.wait_ready(SECOND).await;
    assert!(matches!(waited, Err(VncError::Timeout(_))));
    let close = async {
        tokio::task::yield_now().await;
        client.close().unwrap();
    };
    let (ended, ()) = tokio::join!(client.run_handshake_and_loop(), close);
    assert!(matches!(*ended, VncError::Closed));
}

#[tokio::test]
async fn early_input_follows_the_handshake() {
    let (peer, stream) = tokio::io::duplex(1024);
    let (reader, writer) = tokio::io::split(stream);
    let client = LitevirtAiClient::from_transport(reader, writer).unwrap();
    client.inject_pointer(10, 10, 1).unwrap();
    client.inject_key(0x20, true).unwrap();
    let server = async {
        let (mut from_client, mut to_client) = tokio::io::split(peer);
        tokio::io::AsyncWriteExt::write_all(&mut to_client, &handshake(2, 2))
            .await
            .unwrap();
        let mut setup = [0; 12 + 1 + 1 + 28 + 10];
        from_client.read_exact(&mut setup).await.unwrap();
        let mut input = [0; 14];
        from_client.read_exact(&mut input).await.unwrap();
        client.close().unwrap();
        input
    };
    let (ended, input) = tokio::join!(client.run_handshake_and_loop(), server);
    assert_eq!(input, [5, 1, 0, 10, 0, 10, 4, 1, 0, 0, 0, 0, 0, 0x20]);
    assert!(matches!(*ended, VncError::Closed));
}

proptest! {
    #[test]
    fn any_stream_is_survived(noise: Vec<u8>, keep in 0..43_usize) {
        let script = [&handshake(2, 2)[..keep], &noise].concat();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(run(script));
    }
}
