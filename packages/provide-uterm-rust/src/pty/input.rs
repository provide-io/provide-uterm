// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What was typed and the terminal has not taken in yet: it holds a few KB
//! until the program reads them.

use std::collections::VecDeque;
use std::io;
use std::sync::Mutex;

use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;

use super::lock;

/// Input that waits for a program to read it. What does not fit is dropped.
pub(super) const MAX_WAITING_INPUT: usize = 1024 * 1024;
const WRITE_SIZE: usize = 4096;

#[derive(Default)]
pub(super) struct WaitingInput {
    bytes: Mutex<VecDeque<u8>>,
    typed: Notify,
}

impl WaitingInput {
    /// Adds `data`, all of it or nothing. False if there is no room for it.
    #[must_use]
    pub(super) fn push(&self, data: &[u8]) -> bool {
        let mut bytes = lock(&self.bytes);
        let fits = bytes.len().saturating_add(data.len()) <= MAX_WAITING_INPUT;
        if fits {
            bytes.extend(data);
            self.typed.notify_one();
        }
        fits
    }

    pub(super) fn clear(&self) {
        lock(&self.bytes).clear();
    }

    /// Writes what was typed as the program reads it, until writing fails.
    pub(super) async fn write_to<W: AsyncWrite + Unpin>(&self, terminal: &mut W) -> io::Error {
        loop {
            let next: Vec<u8> = lock(&self.bytes).iter().take(WRITE_SIZE).copied().collect();
            if next.is_empty() {
                self.typed.notified().await;
                continue;
            }
            match terminal.write(&next).await {
                Ok(written) => drop(lock(&self.bytes).drain(..written.min(next.len()))),
                Err(error) => return error,
            }
        }
    }
}
