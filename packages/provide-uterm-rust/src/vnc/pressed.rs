// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a viewer holds down on a console, and letting go of it for him.

use tokio::io::AsyncWrite;
use tokio::sync::Mutex;

use super::error::VncError;
use super::rfb::{CLIENT_KEY_EVENT, CLIENT_POINTER_EVENT};
use super::wire;

/// The most keys held down at once. One more is not passed on: nobody has that
/// many fingers, and what is held is remembered.
const MAX_KEYS: usize = 256;

const STEP: &str = "rfb letting go";

/// The keys and buttons that one viewer pressed and did not let go of.
///
/// A console keeps them down when he may type no more or is gone: a modifier
/// changes whatever the next one types, and a letter repeats without end.
#[derive(Debug, Default)]
pub struct Pressed(Mutex<Held>);

#[derive(Debug, Default)]
struct Held {
    /// By their symbols, in the order in which they went down.
    keys: Vec<[u8; 4]>,
    buttons: u8,
    /// Where the pointer was last.
    at: [u8; 4],
}

impl Held {
    /// Notes what `message` presses or lets go of. Returns whether to pass it
    /// on.
    fn note(&mut self, message: &[u8]) -> bool {
        match *message {
            [CLIENT_KEY_EVENT, down, _, _, k0, k1, k2, k3] => {
                let key = [k0, k1, k2, k3];
                if down == 0 {
                    self.keys.retain(|held| *held != key);
                } else if !self.keys.contains(&key) {
                    if self.keys.len() == MAX_KEYS {
                        return false;
                    }
                    self.keys.push(key);
                }
            }
            [CLIENT_POINTER_EVENT, buttons, x0, x1, y0, y1] => {
                self.buttons = buttons;
                self.at = [x0, x1, y0, y1];
            }
            _ => {}
        }
        true
    }

    async fn let_go<W: AsyncWrite + Unpin>(&mut self, writer: &mut W) -> Result<bool, VncError> {
        let any = !self.keys.is_empty() || self.buttons != 0;
        while let Some([k0, k1, k2, k3]) = self.keys.first().copied() {
            let up = [CLIENT_KEY_EVENT, 0, 0, 0, k0, k1, k2, k3];
            wire::send(writer, &up, STEP).await?;
            self.keys.remove(0);
        }
        if self.buttons != 0 {
            let [x0, x1, y0, y1] = self.at;
            let up = [CLIENT_POINTER_EVENT, 0, x0, x1, y0, y1];
            wire::send(writer, &up, STEP).await?;
            self.buttons = 0;
        }
        Ok(any)
    }
}

impl Pressed {
    /// Passes a key, a click or a paste on if `allowed` says so, or else lets
    /// go of all that is held. Nothing comes between the question and the
    /// writing, least of all [`Self::let_go`].
    pub(super) async fn pass<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut W,
        message: &[u8],
        allowed: impl FnOnce() -> bool,
        step: &'static str,
    ) -> Result<(), VncError> {
        let mut held = self.0.lock().await;
        if !allowed() {
            held.let_go(writer).await?;
        } else if held.note(message) {
            wire::send(writer, message, step).await?;
        }
        Ok(())
    }

    /// Lets go of whatever is held, in the viewer's place. Returns whether
    /// anything was. `writer` takes whole messages, as in
    /// [`filter_rfb_input`](super::filter_rfb_input).
    ///
    /// # Errors
    /// [`VncError::Io`] or [`VncError::Timeout`] for a write that fails; what
    /// was not let go of is still held.
    pub async fn let_go<W: AsyncWrite + Unpin>(&self, writer: &mut W) -> Result<bool, VncError> {
        self.0.lock().await.let_go(writer).await
    }
}
