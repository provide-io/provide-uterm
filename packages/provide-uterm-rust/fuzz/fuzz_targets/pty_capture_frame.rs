// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The capture socket's bytes: no panic, the queue stays in bounds, and what
//! was kept is a run of the input's own frames.

#![no_main]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use libfuzzer_sys::fuzz_target;
use provide_uterm::pty::{parse_geometry, parse_input_path, CaptureQueue, HEADER_SIZE};

fuzz_target!(|input: (u8, u16, &[u8])| {
    let (max_frames, max_bytes, data) = input;
    let queue = CaptureQueue::with_limits(usize::from(max_frames), usize::from(max_bytes));
    {
        let reading = pin!(queue.ingest(data, None));
        // A slice is always ready, so one poll reads it all.
        let done = reading.poll(&mut Context::from_waker(Waker::noop()));
        assert_eq!(done, Poll::Ready(()));
    }
    assert!(queue.len() <= usize::from(max_frames).max(1));
    let (mut frames, mut bytes) = (0, 0);
    while let Some(frame) = queue.try_pop() {
        frames += 1;
        bytes += frame.data.len();
        if let Some(size) = parse_geometry(&frame.data) {
            assert!((1..=1000).contains(&size.cols()) && (1..=1000).contains(&size.rows()));
        }
        if let Some(path) = parse_input_path(&frame.data) {
            assert!(path.is_empty() || path.starts_with('/'));
        }
    }
    assert!(frames <= 1 || bytes <= usize::from(max_bytes));
    assert!(frames * HEADER_SIZE + bytes <= data.len());
});
