// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! RFB client messages and the headers a server answers with.

use super::error::VncError;
use super::MAX_RFB_DIMENSION;

pub(super) const CLIENT_SET_PIXEL_FORMAT: u8 = 0;
pub(super) const CLIENT_SET_ENCODINGS: u8 = 2;
pub(super) const CLIENT_UPDATE_REQUEST: u8 = 3;
pub(super) const CLIENT_KEY_EVENT: u8 = 4;
pub(super) const CLIENT_POINTER_EVENT: u8 = 5;
pub(super) const CLIENT_CUT_TEXT: u8 = 6;

pub(super) const SERVER_FRAMEBUFFER_UPDATE: u8 = 0;
pub(super) const SERVER_COLOUR_MAP: u8 = 1;
pub(super) const SERVER_BELL: u8 = 2;
pub(super) const SERVER_CUT_TEXT: u8 = 3;

pub(super) const ENCODING_RAW: i32 = 0;
pub(super) const ENCODING_COPY_RECT: i32 = 1;

/// The security type that needs no credential.
pub(super) const SECURITY_NONE: u8 = 1;
/// Classic VNC authentication.
pub(super) const SECURITY_VNC_AUTH: u8 = 2;

/// The version this client speaks when the server offers it.
pub(super) const VERSION_38: &[u8; 12] = b"RFB 003.008\n";

fn coordinate(v: i64) -> [u8; 2] {
    u16::try_from(v.max(0)).unwrap_or(u16::MAX).to_be_bytes()
}

/// A `PointerEvent`. Coordinates are clamped to `0..=65535`.
#[must_use]
pub fn encode_pointer_event(x: i64, y: i64, button_mask: u8) -> [u8; 6] {
    let ([x0, x1], [y0, y1]) = (coordinate(x), coordinate(y));
    [CLIENT_POINTER_EVENT, button_mask, x0, x1, y0, y1]
}

/// A `KeyEvent` for an X11 keysym.
#[must_use]
pub fn encode_key_event(key_sym: u32, down: bool) -> [u8; 8] {
    let [a, b, c, d] = key_sym.to_be_bytes();
    [CLIENT_KEY_EVENT, u8::from(down), 0, 0, a, b, c, d]
}

/// `SetPixelFormat` for 32-bit true colour with 8-bit channels.
pub(super) fn encode_set_pixel_format(big_endian: bool, [r, g, b]: [u8; 3]) -> [u8; 20] {
    [
        CLIENT_SET_PIXEL_FORMAT,
        0,
        0,
        0,
        32, // bits per pixel
        24, // depth
        u8::from(big_endian),
        1, // true colour
        0,
        255, // red max
        0,
        255, // green max
        0,
        255, // blue max
        r,
        g,
        b,
        0,
        0,
        0,
    ]
}

/// `SetEncodings`, in preference order.
pub(super) fn encode_set_encodings<const N: usize>(encodings: [i32; N]) -> Vec<u8> {
    let count = u16::try_from(N).unwrap_or(u16::MAX);
    let mut msg = vec![CLIENT_SET_ENCODINGS, 0];
    msg.extend_from_slice(&count.to_be_bytes());
    for encoding in encodings {
        msg.extend_from_slice(&encoding.to_be_bytes());
    }
    msg
}

/// A `FramebufferUpdateRequest` for the whole screen.
pub(super) fn encode_update_request((width, height): (u16, u16), incremental: bool) -> [u8; 10] {
    let ([w0, w1], [h0, h1]) = (width.to_be_bytes(), height.to_be_bytes());
    [
        CLIENT_UPDATE_REQUEST,
        u8::from(incremental),
        0,
        0,
        0,
        0,
        w0,
        w1,
        h0,
        h1,
    ]
}

/// The fixed part of `ServerInit`: a validated size and the length of the
/// desktop name that follows. The server's own pixel format is irrelevant, as
/// the client always sets one.
pub(super) fn parse_server_init(raw: &[u8; 24]) -> Result<((u16, u16), u32), VncError> {
    let [w0, w1, h0, h1, .., n0, n1, n2, n3] = *raw;
    let (width, height) = (u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1]));
    let valid = |side: u16| (1..=MAX_RFB_DIMENSION).contains(&u32::from(side));
    if !valid(width) || !valid(height) {
        return Err(VncError::Dimensions {
            width: width.into(),
            height: height.into(),
        });
    }
    let name_len = u32::from_be_bytes([n0, n1, n2, n3]);
    if name_len > super::MAX_NAME_LEN {
        return Err(VncError::NameTooLong(name_len));
    }
    Ok(((width, height), name_len))
}

/// A rectangle header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rect {
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) w: u16,
    pub(super) h: u16,
    pub(super) encoding: i32,
}

impl Rect {
    pub(super) fn parse(raw: [u8; 12]) -> Self {
        let [x0, x1, y0, y1, w0, w1, h0, h1, e0, e1, e2, e3] = raw;
        Self {
            x: u16::from_be_bytes([x0, x1]),
            y: u16::from_be_bytes([y0, y1]),
            w: u16::from_be_bytes([w0, w1]),
            h: u16::from_be_bytes([h0, h1]),
            encoding: i32::from_be_bytes([e0, e1, e2, e3]),
        }
    }

    pub(super) fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Refuse a rectangle that leaves a `width`×`height` screen. Passing also
    /// caps [`Self::byte_len`] at the framebuffer's own size.
    pub(super) fn check_inside(self, (width, height): (u16, u16)) -> Result<(), VncError> {
        let fits = |at: u16, len: u16, side: u16| u32::from(at) + u32::from(len) <= side.into();
        if fits(self.x, self.w, width) && fits(self.y, self.h, height) {
            return Ok(());
        }
        let Self { x, y, w, h, .. } = self;
        Err(VncError::RectOutOfBounds { x, y, w, h })
    }

    /// Bytes in the rectangle at 32 bits a pixel.
    pub(super) fn byte_len(self) -> usize {
        usize::from(self.w)
            .saturating_mul(self.h.into())
            .saturating_mul(4)
    }
}
