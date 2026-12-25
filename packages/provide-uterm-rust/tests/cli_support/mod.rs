// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Running the command tree in-process, with its output captured.

// Reason: each test binary uses its own part of this module, and a test
// asserts by panicking.
#![allow(dead_code, unreachable_pub, clippy::expect_used)]

use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use provide_uterm::cli::{run, Console};
use tokio_util::sync::CancellationToken;

/// How long anything may take.
const WAIT: Duration = Duration::from_secs(10);

/// A stream whose content can be looked at.
#[derive(Clone, Default)]
pub struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut content = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        content.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Captured {
    pub fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("lock").clone()).expect("UTF-8")
    }
}

/// A command that runs until it is stopped.
pub struct Running {
    pub out: Captured,
    pub err: Captured,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<i32>,
}

/// Starts `uterm` with `args`.
pub fn start(args: &[&str]) -> Running {
    let (out, err) = (Captured::default(), Captured::default());
    let console = Console::new(out.clone(), err.clone());
    let args: Vec<String> = std::iter::once("uterm")
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect();
    let shutdown = CancellationToken::new();
    let stopped = shutdown.clone();
    let task = tokio::spawn(async move { run(args, &console, &stopped).await });
    Running {
        out,
        err,
        shutdown,
        task,
    }
}

impl Running {
    /// Waits until `stream` shows `text`.
    pub async fn shows(&self, stream: &Captured, text: &str) -> String {
        let shown = async {
            while !stream.text().contains(text) {
                assert!(!self.task.is_finished(), "ended: {:?}", self.err.text());
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            stream.text()
        };
        tokio::time::timeout(WAIT, shown).await.expect("shown")
    }

    /// Waits for the command to end by itself.
    pub async fn ends(self) -> (i32, String, String) {
        let code = tokio::time::timeout(WAIT, self.task).await;
        let code = code.expect("in time").expect("no panic");
        (code, self.out.text(), self.err.text())
    }

    /// Asks the command to end.
    pub async fn stop(self) -> (i32, String, String) {
        self.shutdown.cancel();
        self.ends().await
    }
}

/// Runs `uterm` with `args` to its end: the exit code, output and errors.
pub async fn uterm(args: &[&str]) -> (i32, String, String) {
    start(args).ends().await
}
