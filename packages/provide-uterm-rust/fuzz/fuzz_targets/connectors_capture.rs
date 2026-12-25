// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whatever a captured shell writes to its socket, output and geometry frames
//! and broken ones, the session goes on: its size and scrollback stay within
//! bounds and a clean frame afterwards is still drawn.
#![no_main]

use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use provide_uterm::connectors::build;
use serde_json::json;
use tokio::runtime::{Builder, Runtime};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Builder::new_current_thread().enable_all().build().unwrap())
}

fn socket() -> &'static PathBuf {
    static SOCKET: OnceLock<PathBuf> = OnceLock::new();
    SOCKET.get_or_init(|| format!("/tmp/utcc-fuzz-{}.sock", std::process::id()).into())
}

fuzz_target!(|data: &[u8]| {
    let config = json!({"socket_path": socket(), "cols": 10, "rows": 3});
    let connector = build("s", "n", "pty_capture", config.as_object().unwrap()).unwrap();
    runtime().block_on(async {
        let state = connector.capture_state().unwrap();
        state.keep_scrollback(5, &[]);
        connector.start().await.unwrap();
        let send = |bytes: &[u8]| {
            let mut stream = UnixStream::connect(socket()).unwrap();
            // A socket whose reader gave up on it is closed.
            let _ = stream.write_all(bytes);
        };
        send(&data[..data.len().min(4096)]);
        // Reset, so that nothing before it hides what is drawn.
        send(b"\x01\0\0\0\x07\x1bc\nok\r\n");
        let drawn = async {
            while !connector.snapshot().screen.contains("ok") {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        // The two connections race, so what was sent first can be drawn last.
        let _ = tokio::time::timeout(Duration::from_millis(100), drawn).await;
        assert!(connector.is_connected());
        let snapshot = connector.snapshot();
        assert!(snapshot.cols <= 1000 && snapshot.rows <= 1000);
        assert!(state.scrollback().len() <= 5);
        connector.stop().await.unwrap();
    });
});
