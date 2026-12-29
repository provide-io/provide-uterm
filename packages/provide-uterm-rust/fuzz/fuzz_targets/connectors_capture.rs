// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A producer's write boundaries cannot change the captured frames. Check
//! restoration without starting a listener. Socket lifecycle and live redraw
//! are covered in src/connectors/tests/capture.rs.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::connectors::build;
use provide_uterm::pty::{CaptureQueue, CHANNEL_GEOMETRY, CHANNEL_STDOUT};
use serde_json::json;
use tokio::io::AsyncReadExt as _;

fn encode(bytes: &mut Vec<u8>, channel: u8, payload: &[u8]) {
    bytes.push(channel);
    bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(payload);
}

fuzz_target!(|input: &[u8]| {
    let data = &input[..input.len().min(4096)];
    let cols = data.first().copied().unwrap_or(0) % 120 + 1;
    let rows = data.get(1).copied().unwrap_or(0) % 48 + 1;
    let geometry = [0, cols, 0, rows];
    let mut bytes = Vec::new();
    encode(&mut bytes, CHANNEL_GEOMETRY, &geometry);
    encode(&mut bytes, CHANNEL_STDOUT, data);
    encode(&mut bytes, CHANNEL_STDOUT, b"ok");

    let split = data
        .iter()
        .fold(0usize, |acc, &byte| acc + usize::from(byte))
        % (bytes.len() + 1);
    let (head, tail) = bytes.split_at(split);
    let queue = CaptureQueue::with_limits(3, 4102);
    // Both slices are immediately readable, even when the split is mid-header.
    futures_util::FutureExt::now_or_never(queue.ingest(head.chain(tail), None)).unwrap();
    let size = queue.try_pop().unwrap();
    assert_eq!(size.channel, CHANNEL_GEOMETRY);
    let size = provide_uterm::pty::parse_geometry(&size.data).unwrap();
    assert_eq!((size.cols(), size.rows()), (cols.into(), rows.into()));
    let output = queue.try_pop().unwrap();
    assert_eq!(output.channel, CHANNEL_STDOUT);
    assert_eq!(output.data, data);
    let marker = queue.try_pop().unwrap();
    assert_eq!(marker.channel, CHANNEL_STDOUT);
    assert_eq!(marker.data, b"ok");
    assert!(queue.is_empty());

    let config = json!({"socket_path": "/capture.sock", "cols": 10, "rows": 3});
    let connector = build("s", "n", "pty_capture", config.as_object().unwrap()).unwrap();
    let state = connector.capture_state().unwrap();
    let text = String::from_utf8_lossy(&output.data);
    let history: Vec<_> = text.lines().map(str::to_owned).collect();
    state.keep_scrollback(5, &history);
    state
        .restore_screen(&text, size.cols(), size.rows())
        .unwrap();
    assert_eq!(
        state.scrollback(),
        history[history.len().saturating_sub(5)..]
    );
    assert!(!connector.is_connected());
});
