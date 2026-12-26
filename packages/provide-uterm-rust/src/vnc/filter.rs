// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a viewer may send a graphical session.
//!
//! Everything that only reads the screen passes through; keystrokes, pointer
//! movement and clipboard writes are gated on the policy engine.

use tokio::io::{AsyncRead, AsyncWrite};

use super::error::{Step, VncError};
use super::pressed::Pressed;
use super::rfb::{
    CLIENT_CUT_TEXT, CLIENT_KEY_EVENT, CLIENT_POINTER_EVENT, CLIENT_SET_ENCODINGS,
    CLIENT_SET_PIXEL_FORMAT, CLIENT_UPDATE_REQUEST, SECURITY_NONE,
};
use super::wire::{self, Wire};
use super::PolicyEngine;

/// Largest clipboard payload relayed, in bytes.
pub const MAX_CUT_TEXT: u32 = 1 << 20;

/// RFB's extended clipboard sets the top bit of the length; the rest is the
/// real size.
const EXTENDED_CLIPBOARD_MASK: u32 = 0x7FFF_FFFF;

const STEP: &str = "rfb client input";

/// Who is at the browser end of a relay.
#[derive(Debug, Clone, Copy)]
pub struct RelayPrincipal<'a> {
    /// The session being watched.
    pub session_id: &'a str,
    /// The lease held, or empty for none.
    pub lease_id: &'a str,
    /// The principal.
    pub principal_id: &'a str,
    /// The principal's policy role.
    pub principal_role: &'a str,
}

/// Copy a client's RFB messages, dropping the ones it may not send.
///
/// With no `policy` nobody may act, only watch. A refused message is dropped
/// silently, because the protocol has no room for an error; so is a clipboard
/// write over [`MAX_CUT_TEXT`], since failing would black the screen for
/// everyone watching. Every message reaches `writer` in one write.
///
/// `policy` is asked about each key, click and paste. `pressed` has what the
/// client holds down: the first one refused lets go of it. The caller does so
/// when it hears of a lost lease before the client says anything, and when the
/// client is gone.
/// `on_ready` runs once the client's first update request has gone out.
///
/// Returns when the client hangs up between messages.
///
/// # Errors
/// [`VncError::UnsupportedSecurityType`] or [`VncError::ClientMessage`] for a
/// message that cannot be followed; [`VncError::Io`] for a stream that ends or
/// stalls inside a message, or a write that fails.
pub async fn filter_rfb_input<R, W, F>(
    writer: &mut W,
    reader: R,
    policy: Option<&(dyn PolicyEngine + Sync)>,
    who: &RelayPrincipal<'_>,
    pressed: &Pressed,
    on_ready: F,
) -> Result<(), VncError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: FnOnce(),
{
    let allowed = || {
        policy.is_some_and(|policy| {
            policy
                .can_inject(
                    who.session_id,
                    who.lease_id,
                    who.principal_id,
                    who.principal_role,
                )
                .is_ok()
        })
    };
    let mut on_ready = Some(on_ready);
    let mut wire = Wire(reader);

    let version: [u8; 12] = wire.array().await.step(STEP)?;
    wire::send(writer, &version, STEP).await?;
    let [security] = wire.array().await.step(STEP)?;
    if security != SECURITY_NONE {
        return Err(VncError::UnsupportedSecurityType(security.into()));
    }
    wire::send(writer, &[security], STEP).await?;
    let client_init: [u8; 1] = wire.array().await.step(STEP)?;
    wire::send(writer, &client_init, STEP).await?;

    while let Some(kind) = wire.next_message().await.step(STEP)? {
        let mut message = vec![kind];
        let gated = match kind {
            CLIENT_SET_PIXEL_FORMAT => {
                message.extend(wire.array::<19>().await.step(STEP)?);
                false
            }
            CLIENT_SET_ENCODINGS => {
                let header: [u8; 3] = wire.array().await.step(STEP)?;
                let [_, n0, n1] = header;
                let count = usize::from(u16::from_be_bytes([n0, n1]));
                message.extend(header);
                message.extend(wire.bytes(count * 4).await.step(STEP)?);
                false
            }
            CLIENT_UPDATE_REQUEST => {
                message.extend(wire.array::<9>().await.step(STEP)?);
                false
            }
            CLIENT_KEY_EVENT => {
                message.extend(wire.array::<7>().await.step(STEP)?);
                true
            }
            CLIENT_POINTER_EVENT => {
                message.extend(wire.array::<5>().await.step(STEP)?);
                true
            }
            CLIENT_CUT_TEXT => {
                let header: [u8; 7] = wire.array().await.step(STEP)?;
                let [_, _, _, len @ ..] = header;
                let len = u32::from_be_bytes(len) & EXTENDED_CLIPBOARD_MASK;
                if len > MAX_CUT_TEXT {
                    match wire.skip(len).await {
                        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                            return Ok(());
                        }
                        drained => drained.step(STEP)?,
                    }
                    continue;
                }
                message.extend(header);
                message.extend(wire.bytes(len as usize).await.step(STEP)?);
                true
            }
            other => return Err(VncError::ClientMessage(other)),
        };
        if gated {
            pressed.pass(writer, &message, allowed, STEP).await?;
            continue;
        }
        wire::send(writer, &message, STEP).await?;
        if kind == CLIENT_UPDATE_REQUEST {
            if let Some(on_ready) = on_ready.take() {
                on_ready();
            }
        }
    }
    Ok(())
}
