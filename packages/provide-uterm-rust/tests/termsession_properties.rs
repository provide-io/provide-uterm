// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a session shows does not depend on how the network cuts its output.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::controlchannel::encode_control_frame;
use provide_uterm::emulator::Encoding;
use provide_uterm::termsession::{Options, TransportSession, WatchEvent};
use provide_uterm::transports::{
    CloseInitiator, ConnectOptions, ConnectionTransport, TransportClose, TransportClosedError,
    TransportFuture,
};
use serde_json::{json, Value};

/// Says its reads one by one, then hangs up.
struct Script(Mutex<VecDeque<Vec<u8>>>);

impl ConnectionTransport for Script {
    fn connect<'a>(&'a self, _: &'a str, _: u16, _: &'a ConnectOptions) -> TransportFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn disconnect(&self) -> TransportFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn send<'a>(&'a self, _: &'a [u8]) -> TransportFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn receive(&self, _: usize, _: Duration) -> TransportFuture<'_, Vec<u8>> {
        let next = self.0.lock().unwrap().pop_front();
        Box::pin(async move {
            let over = TransportClose::new(CloseInitiator::Remote);
            next.ok_or_else(|| TransportClosedError::new("over", over).into())
        })
    }

    fn is_connected(&self) -> bool {
        true
    }
}

struct Played {
    screen: String,
    output: Vec<u8>,
    frames: Vec<Value>,
}

/// Plays `reads` to the end.
fn play(reads: Vec<Vec<u8>>, options: Options) -> Played {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let script = Arc::new(Script(Mutex::new(reads.into())));
        let connect = Box::new(|| Box::pin(async { Ok(()) }) as _);
        let session = TransportSession::new(script, connect, options).unwrap();
        let output = Arc::new(Mutex::new(Vec::new()));
        let frames = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&output);
        session.add_watch(Box::new(move |event| {
            if let WatchEvent::Output { data, .. } = event {
                sink.lock().unwrap().extend_from_slice(data);
            }
        }));
        let sink = Arc::clone(&frames);
        session.add_control_frame_watch(Box::new(move |payload| {
            sink.lock().unwrap().push(Value::Object(payload.clone()));
        }));
        session.connect().await.unwrap();
        while session.is_connected() {
            tokio::task::yield_now().await;
        }
        let played = Played {
            screen: session.snapshot().screen,
            output: output.lock().unwrap().clone(),
            frames: frames.lock().unwrap().clone(),
        };
        played
    })
}

fn options(control_frames: bool, receive_encoding: Encoding) -> Options {
    Options {
        control_frames,
        receive_encoding,
        cols: 20,
        rows: 4,
        ..Options::default()
    }
}

fn cut(data: &[u8], sizes: &[usize]) -> Vec<Vec<u8>> {
    let mut rest = data;
    let mut reads = Vec::new();
    for &size in sizes.iter().cycle() {
        if rest.is_empty() {
            break;
        }
        let (read, later) = rest.split_at(size.min(rest.len()));
        reads.push(read.to_vec());
        rest = later;
    }
    reads
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn text_and_frames_survive_any_cuts(
        parts in proptest::collection::vec(("[a-zé中 ]{0,12}", any::<u16>()), 0..6),
        sizes in proptest::collection::vec(1_usize..9, 1..8),
    ) {
        let (mut wire, mut text, mut frames) = (String::new(), String::new(), Vec::new());
        for (word, number) in parts {
            let frame = json!({"type": "n", "n": number, "word": word});
            wire += &word;
            wire += &encode_control_frame(frame.as_object().unwrap());
            text += &word;
            frames.push(frame);
        }
        let played = play(cut(wire.as_bytes(), &sizes), options(true, Encoding::Utf8));
        prop_assert_eq!(played.output, text.as_bytes());
        prop_assert_eq!(played.frames, frames);
    }

    /// No output breaks a session: it ends when the peer hangs up, not before.
    #[test]
    fn any_bytes_are_survived(
        reads in proptest::collection::vec(
            prop_oneof![
                proptest::collection::vec(any::<u8>(), 0..40),
                "\u{10}\u{2}[0-9a-f]{0,8}:?[{}\"a:]{0,8}".prop_map(String::into_bytes),
            ],
            0..8,
        ),
        control_frames: bool,
        utf8: bool,
    ) {
        let encoding = if utf8 { Encoding::Utf8 } else { Encoding::Cp437 };
        let played = play(reads.clone(), options(control_frames, encoding));
        if !control_frames {
            prop_assert_eq!(played.output, reads.concat());
        }
        prop_assert_eq!(played.screen.split('\n').count(), 4);
    }
}
