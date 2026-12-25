// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A peer's output, read by read, cannot end a session or its screen. The
//! first byte picks the options; a 0xFF ends a read.
#![no_main]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use provide_uterm::emulator::Encoding;
use provide_uterm::termsession::{Options, TransportSession};
use provide_uterm::transports::{
    ConnectOptions, ConnectionTransport, TransportError, TransportFuture,
};
use tokio::runtime::{Builder, Runtime};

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
        Box::pin(async move { next.ok_or(TransportError::NotConnected) })
    }

    fn is_connected(&self) -> bool {
        true
    }
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Builder::new_current_thread().enable_all().build().unwrap())
}

fuzz_target!(|data: &[u8]| {
    let Some((flags, data)) = data.split_first() else {
        return;
    };
    let reads: VecDeque<_> = data.split(|b| *b == 0xFF).map(<[u8]>::to_vec).collect();
    let options = Options {
        cols: 20,
        rows: 5,
        control_frames: flags & 1 != 0,
        receive_encoding: if flags & 2 != 0 {
            Encoding::Utf8
        } else {
            Encoding::Cp437
        },
        ..Options::default()
    };
    runtime().block_on(async {
        let connect = Box::new(|| Box::pin(async { Ok(()) }) as _);
        let script = Arc::new(Script(Mutex::new(reads)));
        let session = TransportSession::new(script.clone(), connect, options).unwrap();
        session.add_control_frame_watch(Box::new(|frame| {
            serde_json::to_string(frame).unwrap();
        }));
        let capture = session.capture_output(64);
        session.connect().await.unwrap();
        while session.is_connected() {
            tokio::task::yield_now().await;
        }
        assert!(script.0.lock().unwrap().is_empty());
        assert!(capture.text().chars().count() <= 64);
        assert_eq!(session.snapshot().screen.split('\n').count(), 5);
        assert_eq!(session.close_info().unwrap().detail, "Not connected");
    });
});
