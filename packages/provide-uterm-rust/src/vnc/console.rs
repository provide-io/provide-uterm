// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a session and its background loop share.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::io::AsyncWrite;
use tokio::sync::{mpsc, watch};

use super::error::VncError;
use super::tracker::FramebufferTracker;
use super::wire;
use crate::gui::RgbaImage;

/// Input events queued ahead of the console before injection is refused.
const INPUT_QUEUE: usize = 256;

pub(super) struct Console {
    tracker: Mutex<FramebufferTracker>,
    /// `None` once the session is closing.
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    closing: watch::Sender<bool>,
}

/// Every critical section leaves its value consistent, so poison is ignored.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Console {
    /// The shared state, and the queue its loop drains.
    pub(super) fn new(tracker: FramebufferTracker) -> (Self, mpsc::Receiver<Vec<u8>>) {
        let (input, queue) = mpsc::channel(INPUT_QUEUE);
        let console = Self {
            tracker: Mutex::new(tracker),
            input: Mutex::new(Some(input)),
            closing: watch::Sender::new(false),
        };
        (console, queue)
    }

    pub(super) fn tracker(&self) -> MutexGuard<'_, FramebufferTracker> {
        lock(&self.tracker)
    }

    pub(super) fn screenshot(&self) -> RgbaImage {
        self.tracker().image()
    }

    /// Queue an input message for the console.
    pub(super) fn inject(&self, message: &[u8]) -> Result<(), VncError> {
        let input = lock(&self.input);
        let sender = input.as_ref().ok_or(VncError::Closed)?;
        sender.try_send(message.to_vec()).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => VncError::QueueFull,
            mpsc::error::TrySendError::Closed(_) => VncError::Closed,
        })
    }

    /// Refuse further input. The loop delivers what is queued, then ends.
    pub(super) fn close(&self) {
        lock(&self.input).take();
        self.closing.send_replace(true);
    }

    /// Wait until the session is closing.
    pub(super) async fn closing(&self) {
        // Err means the sender is gone, which `&self` rules out.
        let _ = self.closing.subscribe().wait_for(|closing| *closing).await;
    }
}

/// Deliver queued input until the session closes or the console fails.
pub(super) async fn pump_input<W: AsyncWrite + Unpin>(
    writer: &tokio::sync::Mutex<W>,
    queue: &mut mpsc::Receiver<Vec<u8>>,
) -> VncError {
    while let Some(message) = queue.recv().await {
        // One lock per message, so an update request cannot split it.
        let mut writer = writer.lock().await;
        if let Err(err) = wire::send(&mut *writer, &message, "rfb input").await {
            return err;
        }
    }
    VncError::Closed
}
