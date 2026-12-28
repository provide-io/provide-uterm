// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `RfbClient`, against scripted streams and a loopback server.

use std::time::Duration;

use proptest::prelude::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use super::super::console::Console;
use super::super::rfb_client::{
    bgra_to_rgba, negotiate_security, negotiate_version, read_server_init, updates,
};
use super::super::wire::{Wire, STALL_TIMEOUT};
use super::super::{dial_rfb, FramebufferTracker, RfbClient, RfbOptions, VncError, VncPassword};
use super::support::{handshake, raw_update, rect, scripted, server_init, update_header, Recorder};
use crate::gui::{encode_image, GraphicalSession, RgbaImage};

const LOOPBACK: &str = "127.0.0.1";
const V38: &[u8; 12] = b"RFB 003.008\n";
const V37: &[u8; 12] = b"RFB 003.007\n";
const V33: &[u8; 12] = b"RFB 003.003\n";

fn pixel(image: &RgbaImage, x: usize, y: usize) -> [u8; 4] {
    let at = (y * image.width() as usize + x) * 4;
    image.pixels()[at..at + 4].try_into().unwrap()
}

/// A session over `script`, once everything in it has been applied.
async fn play(script: Vec<u8>, writer: Recorder) -> Result<RfbClient, VncError> {
    let client = RfbClient::from_stream(scripted(script, writer), &RfbOptions::default()).await?;
    client.ended().await;
    Ok(client)
}

#[tokio::test]
async fn version_prefers_38_and_refuses_a_non_rfb_peer() {
    for version in [V38, V33, b"RFB 003.889\n"] {
        let writer = Recorder::new();
        let got = negotiate_version(&mut Wire(&version[..]), &mut writer.clone()).await;
        assert_eq!(&got.unwrap(), version);
        assert_eq!(writer.messages(), [version]);
    }
    let writer = Recorder::new();
    let err = negotiate_version(&mut Wire(&b"HTTP/1.1 200"[..]), &mut writer.clone()).await;
    assert!(err.unwrap_err().to_string().contains("not an RFB server"));
    assert_eq!(writer.messages().len(), 0);
}

async fn security(
    script: &[u8],
    version: &[u8; 12],
    password: Option<&str>,
) -> (Result<(), String>, Vec<Vec<u8>>, usize) {
    let password = password.map(|p| VncPassword::new(p.as_bytes()));
    let writer = Recorder::new();
    let mut wire = Wire(script);
    let got = negotiate_security(&mut wire, &mut writer.clone(), *version, password.as_ref()).await;
    (
        got.map_err(|err| err.to_string()),
        writer.messages(),
        wire.0.len(),
    )
}

#[tokio::test]
async fn security_across_versions() {
    let ok = |sent: &[&[u8]], left| (Ok(()), sent.iter().map(|m| m.to_vec()).collect(), left);
    assert_eq!(
        security(&[2, 1, 2, 0, 0, 0, 0], V38, None).await,
        ok(&[&[1]], 0)
    );
    // 3.7 has no SecurityResult for type None: what follows is not consumed.
    assert_eq!(security(&[1, 1, 9], V37, None).await, ok(&[&[1]], 1));
    assert_eq!(security(&[0, 0, 0, 1], V33, None).await, ok(&[], 0));
}

#[tokio::test]
async fn security_refusals() {
    for (script, version, want) in [
        (&[0][..], V38, "offered no types"),
        // Reported in ascending order, as the other ports do.
        (&[2, 16, 2], V38, "(offered 2, 16)"),
        (&[1, 1, 0, 0, 0, 1], V38, "security rejected"),
        (&[0, 0, 0, 2], V33, "unsupported RFB security type 2"),
        (&[0, 0], V33, "rfb security type: "),
    ] {
        let err = security(script, version, None).await.0.unwrap_err();
        assert!(err.contains(want), "{err}");
    }
}

#[tokio::test]
async fn vnc_auth_is_used_only_when_needed() {
    let challenge: Vec<u8> = (0..16).collect();
    let answer = hex::decode("b866924125c8eebb9debc1db61c538e2").unwrap();
    let password = Some("password");
    let script = [&[1, 2][..], &challenge, &[0; 4]].concat();
    for version in [V38, V37] {
        let (got, sent, left) = security(&script, version, password).await;
        assert_eq!((got, left), (Ok(()), 0));
        assert_eq!(sent, [vec![2], answer.clone()]);
    }
    let dictated = [&[0, 0, 0, 2][..], &challenge, &[0; 4]].concat();
    let (got, sent, _) = security(&dictated, V33, password).await;
    assert_eq!((got, sent), (Ok(()), vec![answer]));

    // The server's verdict stands.
    let wrong = [&[1, 2][..], &challenge, &[0, 0, 0, 1]].concat();
    let err = security(&wrong, V38, password).await.0.unwrap_err();
    assert_eq!(err, "RFB security rejected");
    // No response is given away when none is needed.
    let (_, sent, _) = security(&[2, 2, 1, 0, 0, 0, 0], V38, password).await;
    assert_eq!(sent, [[1]]);
}

#[tokio::test]
async fn server_init_reads_and_discards_the_name() {
    let init = server_init(640, 480, b"desktop");
    let mut wire = Wire(&init[..]);
    assert_eq!(read_server_init(&mut wire).await.unwrap(), (640, 480));
    assert_eq!(wire.0.len(), 0);
    let err = read_server_init(&mut Wire(&init[..init.len() - 3])).await;
    assert!(err
        .unwrap_err()
        .to_string()
        .starts_with("rfb desktop name: "));
}

#[tokio::test]
async fn a_session_tracks_updates() {
    let script = [
        handshake(4, 2),
        raw_update([1, 0, 1, 1], &[255, 0, 0, 0]),
        // The last rectangle lands only if the two before are consumed exactly.
        update_header(3),
        rect([0; 4], 0),
        rect([0, 0, 1, 1], 1),
        vec![0, 2, 0, 1],
        rect([0, 0, 1, 1], 0),
        vec![9, 8, 7, 0],
    ]
    .concat();
    let writer = Recorder::new();
    let client = play(script, writer.clone()).await.unwrap();
    assert_eq!((client.width(), client.height()), (4, 2));
    let shot = client.screenshot().unwrap();
    assert_eq!(pixel(&shot, 1, 0), [0, 0, 255, 255]); // blue
    assert_eq!(pixel(&shot, 0, 0), [7, 8, 9, 255]);
    let sent = writer.messages();
    assert_eq!(
        sent.iter().map(Vec::len).collect::<Vec<_>>(),
        [12, 1, 1, 20, 12, 10, 10, 10]
    );
    let incremental: Vec<u8> = sent[5..].iter().map(|m| m[1]).collect();
    assert_eq!(incremental, [0, 1, 1]);
}

/// A bell or a copied selection is ordinary traffic, not the end of tracking.
#[tokio::test]
async fn messages_without_pixels_do_not_freeze_the_screen() {
    for message in [
        vec![2],
        vec![3, 0, 0, 0, 0, 0, 0, 3, b'a', b'b', b'c'],
        vec![3, 0, 0, 0, 0, 0, 0, 0],
        vec![1, 0, 0, 0, 0, 1, 1, 2, 3, 4, 5, 6],
    ] {
        let writer = Recorder::new();
        let update = raw_update([0, 0, 1, 1], &[9, 8, 7, 0]);
        let script = [handshake(4, 2), message, update].concat();
        let client = play(script, writer.clone()).await.unwrap();
        assert_eq!(pixel(&client.screenshot().unwrap(), 0, 0), [7, 8, 9, 255]);
        // Only the update is answered; the request before it still stands.
        assert_eq!(writer.messages().len(), 7);
    }
}

/// `CopyRect` carries source coordinates even when it covers nothing.
#[tokio::test]
async fn an_empty_copyrect_is_consumed_exactly() {
    for size in [[0, 0, 0, 0], [0, 0, 0, 1], [0, 0, 1, 0]] {
        let script = [
            handshake(4, 2),
            update_header(2),
            rect(size, 1),
            vec![0, 2, 0, 2],
            rect([0, 0, 1, 1], 0),
            vec![9, 8, 7, 0],
        ]
        .concat();
        let client = play(script, Recorder::new()).await.unwrap();
        assert_eq!(pixel(&client.screenshot().unwrap(), 0, 0), [7, 8, 9, 255]);
    }
}

/// A 3x3 screen whose blue channel reads 1 to 9, in reading order.
fn numbered() -> Vec<u8> {
    let pixels: Vec<u8> = (1..=9).flat_map(|n| [n, 0, 0, 0]).collect();
    [handshake(3, 3), raw_update([0, 0, 3, 3], &pixels)].concat()
}

/// An update carrying one `CopyRect`.
fn copy_update([src_x, src_y]: [u16; 2], to: [u16; 4]) -> Vec<u8> {
    let source = [src_x.to_be_bytes(), src_y.to_be_bytes()].concat();
    [update_header(1), rect(to, 1), source].concat()
}

/// The blue of each pixel, a row at a time.
fn blues(image: &RgbaImage) -> String {
    let rows = image.pixels().chunks_exact(image.width() as usize * 4);
    let rows: Vec<String> = rows
        .map(|row| {
            row.as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[2].to_string())
                .collect()
        })
        .collect();
    rows.join("/")
}

#[tokio::test]
async fn a_copy_may_overlap_its_source() {
    for (from, to, expected) in [
        ([0, 0], [2, 2, 1, 1], "123/456/781"), // apart
        ([0, 0], [0, 1, 3, 2], "123/123/456"), // down onto itself
        ([0, 1], [0, 0, 3, 2], "456/789/789"), // up onto itself
        ([0, 0], [1, 0, 2, 3], "112/445/778"), // right onto itself
        ([1, 0], [0, 0, 2, 3], "233/566/899"), // left onto itself
        ([0, 0], [1, 1, 2, 2], "123/412/745"), // down and right
        ([1, 1], [0, 0, 2, 2], "563/896/789"), // up and left
        ([1, 0], [0, 1, 2, 2], "123/236/569"), // down and left
        ([0, 1], [1, 0, 2, 2], "145/478/789"), // up and right
        ([0, 0], [0, 0, 3, 3], "123/456/789"), // onto itself exactly
    ] {
        let writer = Recorder::new();
        let script = [numbered(), copy_update(from, to)].concat();
        let client = play(script, writer.clone()).await.unwrap();
        let shot = client.screenshot().unwrap();
        assert_eq!(blues(&shot), expected, "{from:?} to {to:?}");
        assert!(shot.pixels().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert_eq!(writer.messages().len(), 8, "both updates are answered");
    }
}

#[tokio::test]
async fn a_copy_that_leaves_the_screen_ends_the_session() {
    for (from, to) in [
        ([2, 0], [0, 0, 2, 1]), // source partly outside, to the right
        ([0, 2], [0, 0, 1, 2]), // and below
        ([3, 0], [0, 0, 1, 1]), // source wholly outside
        ([0, 3], [0, 0, 1, 1]),
        ([65535, 65535], [0, 0, 1, 1]),
        ([0, 0], [2, 0, 2, 1]), // destination partly outside
        ([0, 0], [0, 2, 1, 2]),
        ([0, 0], [3, 0, 1, 1]), // destination wholly outside
        ([0, 0], [65535, 65535, 1, 1]),
        ([0, 0], [0, 0, 65535, 65535]),
    ] {
        let writer = Recorder::new();
        let after = raw_update([0, 0, 1, 1], &[0; 4]);
        let script = [numbered(), copy_update(from, to), after].concat();
        let client = play(script, writer.clone()).await.unwrap();
        let shot = client.screenshot().unwrap();
        assert_eq!(blues(&shot), "123/456/789", "{from:?} to {to:?}");
        assert_eq!(writer.messages().len(), 7, "no further update requested");
        assert!(client.inject_key(1, true).is_err());
    }
}

/// The first pixels of a screenshot, as a PNG viewer decodes them.
#[tokio::test]
async fn a_screenshot_has_the_colours_the_server_sent() {
    // Red, green and blue in the pixel format asked for: blue first, no alpha.
    let sent = [0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0];
    let script = [handshake(4, 2), raw_update([0, 0, 3, 1], &sent)].concat();
    let client = play(script, Recorder::new()).await.unwrap();
    let png = encode_image(&client.screenshot().unwrap()).unwrap();
    let decoded = image::load_from_memory(&png).unwrap().into_rgba8();
    let shown = [0, 1, 2].map(|x| decoded.get_pixel(x, 0).0);
    assert_eq!(
        shown,
        [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
    );
}

#[tokio::test]
async fn malformed_updates_end_the_session() {
    for suffix in [
        vec![99],
        vec![3, 0, 0, 0, 0, 16, 0, 1], // clipboard over the cap
        update_header(9999),
        [update_header(1), rect([3, 0, 4, 1], 0)].concat(),
        [update_header(1), rect([0, 2, 1, 1], 0)].concat(),
        [update_header(1), rect([0, 0, 1, 1], 7)].concat(),
    ] {
        let writer = Recorder::new();
        let script = [handshake(4, 2), suffix, raw_update([0, 0, 1, 1], &[1; 4])].concat();
        let client = play(script, writer.clone()).await.unwrap();
        assert_eq!(writer.messages().len(), 6, "no further update requested");
        assert!(client.inject_key(1, true).is_err());
        assert_eq!(pixel(&client.screenshot().unwrap(), 0, 0), [0; 4]);
    }
}

#[tokio::test]
async fn truncated_updates_request_nothing() {
    let full = raw_update([0, 0, 1, 1], &[1, 2, 3, 4]);
    for cut in [2, 4 + 6, 4 + 12 + 2] {
        let writer = Recorder::new();
        let script = [&handshake(4, 2), &full[..cut]].concat();
        play(script, writer.clone()).await.unwrap();
        assert_eq!(writer.messages().len(), 6);
    }
}

#[tokio::test]
async fn a_failed_update_request_ends_the_loop() {
    let extra = raw_update([0, 0, 1, 1], &[1, 2, 3, 4]);
    let script = [update_header(0), extra.clone()].concat();
    let (console, _queue) = Console::new(FramebufferTracker::new(4, 2).unwrap());
    let writer = Mutex::new(Recorder::failing_after(0));
    let mut wire = Wire(&script[..]);
    let Err(err) = updates(&mut wire, &writer, &console, (4, 2)).await;
    assert_eq!(err.to_string(), "rfb update request: write refused");
    assert_eq!(wire.0, extra);
}

#[tokio::test]
async fn handshake_write_failures_and_truncations_are_reported() {
    for allowed in 0..=5 {
        let writer = Recorder::failing_after(allowed);
        assert!(play(handshake(4, 2), writer).await.is_err(), "{allowed}");
    }
    let full = handshake(4, 2);
    for cut in 0..full.len() {
        let script = full[..cut].to_vec();
        assert!(play(script, Recorder::new()).await.is_err(), "{cut}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_cannot_hold_the_handshake() {
    let (mut peer, stream) = tokio::io::duplex(1024);
    peer.write_all(V38).await.unwrap();
    let options = RfbOptions {
        timeout: Duration::from_secs(3),
        password: None,
    };
    let err = RfbClient::from_stream(stream, &options).await.unwrap_err();
    assert_eq!(err.to_string(), "rfb handshake: timed out");
}

#[tokio::test(start_paused = true)]
async fn an_update_that_stalls_ends_the_session() {
    let (mut peer, stream) = tokio::io::duplex(1024);
    peer.write_all(&handshake(4, 2)).await.unwrap();
    let client = RfbClient::from_stream(stream, &RfbOptions::default())
        .await
        .unwrap();
    let stalled = [update_header(1), rect([0, 0, 4, 2], 0)].concat();
    peer.write_all(&stalled).await.unwrap();
    let start = tokio::time::Instant::now();
    client.ended().await;
    assert!(start.elapsed() >= STALL_TIMEOUT);
}

/// A loopback console: completes the handshake, then hands the socket over.
async fn serve() -> (u16, tokio::task::JoinHandle<TcpStream>) {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(&handshake(4, 2)).await.unwrap();
        let mut setup = [0; 12 + 1 + 1 + 20 + 12 + 10];
        socket.read_exact(&mut setup).await.unwrap();
        socket
    });
    (port, server)
}

#[tokio::test]
async fn input_reaches_a_real_server_and_is_refused_after_close() {
    let (port, server) = serve().await;
    let client = dial_rfb(LOOPBACK, port, &RfbOptions::default())
        .await
        .unwrap();
    let mut socket = server.await.unwrap();
    client.inject_pointer(3, 1, 1).unwrap();
    client.inject_key(0xff0d, true).unwrap();
    client.close().unwrap();
    client.close().unwrap();
    let err = client.inject_pointer(0, 0, 0).unwrap_err().to_string();
    assert!(err.contains("session is closed"), "{err}");
    // What was accepted before the close still arrives, then the connection
    // is released.
    let mut got = Vec::new();
    socket.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, [5, 1, 0, 3, 0, 1, 4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
    client.ended().await;
}

#[tokio::test]
async fn dropping_the_client_releases_the_connection() {
    let (port, server) = serve().await;
    let client = dial_rfb(LOOPBACK, port, &RfbOptions::default())
        .await
        .unwrap();
    drop(client);
    let mut rest = Vec::new();
    server.await.unwrap().read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest.len(), 0);
}

#[tokio::test]
async fn a_session_outlives_its_server_for_reading_only() {
    let (port, server) = serve().await;
    let client = dial_rfb(LOOPBACK, port, &RfbOptions::default())
        .await
        .unwrap();
    drop(server.await.unwrap());
    client.ended().await;
    assert!(client.screenshot().is_ok());
    assert!(client.inject_key(0xff0d, false).is_err());
    assert!(client.close().is_ok());
}

#[tokio::test]
async fn dial_failures() {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hang_up = async { drop(listener.accept().await.unwrap()) };
    let options = RfbOptions::default();
    let (got, ()) = tokio::join!(dial_rfb(LOOPBACK, port, &options), hang_up);
    let err = got.unwrap_err().to_string();
    assert!(err.starts_with("rfb protocol version: "), "{err}");

    drop(listener);
    let err = dial_rfb(LOOPBACK, port, &options).await.unwrap_err();
    assert!(err.to_string().starts_with("rfb dial: "), "{err}");
    for (host, port) in [("", 1), (LOOPBACK, 0)] {
        let err = dial_rfb(host, port, &options).await.unwrap_err();
        assert!(matches!(err, VncError::InvalidParameter(_)));
    }
}

#[tokio::test]
async fn a_full_input_queue_refuses_more() {
    let (mut peer, stream) = tokio::io::duplex(64);
    let script = tokio::spawn(async move {
        peer.write_all(&handshake(4, 2)).await.unwrap();
        let mut setup = [0; 56];
        peer.read_exact(&mut setup).await.unwrap();
        peer // open, and no longer read
    });
    let client = RfbClient::from_stream(stream, &RfbOptions::default())
        .await
        .unwrap();
    let _peer = script.await.unwrap();
    let refused = (0..10_000).find_map(|_| client.inject_key(1, true).err());
    assert!(refused.unwrap().to_string().contains("queue is full"));
}

#[test]
fn bgra_becomes_opaque_rgba() {
    let mut pixels = [1, 2, 3, 0, 4, 5, 6, 0];
    bgra_to_rgba(&mut pixels);
    assert_eq!(pixels, [3, 2, 1, 255, 6, 5, 4, 255]);
}

/// Server output with enough structure to get past the first header.
fn server_bytes() -> impl Strategy<Value = Vec<u8>> {
    let update = (0..5_u16, 0..3_u16, 0..5_u16, 0..3_u16, 0..3_i32).prop_map(|(x, y, w, h, e)| {
        [
            update_header(1),
            rect([x, y, w, h], e),
            vec![7; usize::from(w * h) * 4],
        ]
        .concat()
    });
    let noise = proptest::collection::vec(any::<u8>(), 0..12);
    proptest::collection::vec(prop_oneof![4 => update, 1 => noise], 0..6)
        .prop_map(|parts| parts.concat())
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(future)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_handshake_is_survived(noise in proptest::collection::vec(any::<u8>(), 0..64), keep in 0..43_usize) {
        let script = [&handshake(4, 2)[..keep], &noise].concat();
        block_on(async { let _ = play(script, Recorder::new()).await; });
    }

    /// However the network splits the stream, the screen is the same.
    #[test]
    fn chunking_does_not_matter(tail in server_bytes(), chunk in 1..40_usize) {
        let script = [handshake(4, 2), tail].concat();
        let (whole, split) = block_on(async {
            let whole = play(script.clone(), Recorder::new()).await.unwrap();
            // A duplex of `chunk` bytes never delivers more at once.
            let (peer, stream) = tokio::io::duplex(chunk);
            let (mut from_client, mut to_client) = tokio::io::split(peer);
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut from_client, &mut tokio::io::sink()).await;
            });
            tokio::spawn(async move {
                let _ = to_client.write_all(&script).await;
                let _ = to_client.shutdown().await;
            });
            let split = RfbClient::from_stream(stream, &RfbOptions::default()).await.unwrap();
            split.ended().await;
            (whole.screenshot().unwrap(), split.screenshot().unwrap())
        });
        prop_assert_eq!(whole.pixels(), split.pixels());
    }
}
