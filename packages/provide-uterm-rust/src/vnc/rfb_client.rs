// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A direct RFB connection (Go `RFBClient`).

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{watch, Mutex};
use tokio::time::timeout;

use super::auth::VncPassword;
use super::console::{pump_input, Console};
use super::error::{Step, VncError};
use super::rfb::{
    encode_key_event, encode_pointer_event, encode_set_encodings, encode_set_pixel_format,
    encode_update_request, parse_server_init, Rect, ENCODING_COPY_RECT, ENCODING_RAW,
    SECURITY_NONE, SECURITY_VNC_AUTH, SERVER_FRAMEBUFFER_UPDATE, VERSION_38,
};
use super::tracker::FramebufferTracker;
use super::wire::{self, Wire};
use crate::gui::{GraphicalSession, GuiError, RgbaImage};

/// Most rectangles accepted in one update.
const MAX_RECTS: u16 = 4096;

/// How to reach a console.
#[derive(Debug, Clone)]
pub struct RfbOptions {
    /// How long connecting and the handshake may take together.
    pub timeout: Duration,
    /// Used only when the server does not offer the no-credential type.
    pub password: Option<VncPassword>,
}

impl Default for RfbOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            password: None,
        }
    }
}

/// A live RFB connection, tracked in the background. Dropping it closes it.
pub struct RfbClient {
    console: Arc<Console>,
    ended: watch::Receiver<bool>,
    size: (u16, u16),
}

impl std::fmt::Debug for RfbClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RfbClient")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Connect to `host:port`, complete the handshake and start tracking.
///
/// The caller decides whether `host` may be dialled at all.
///
/// # Errors
/// [`VncError`] for an invalid parameter, a failed connection, a server that
/// refuses or misspeaks, or the deadline passing.
pub async fn dial_rfb(host: &str, port: u16, options: &RfbOptions) -> Result<RfbClient, VncError> {
    if host.is_empty() || port == 0 {
        return Err(VncError::InvalidParameter("host and port".to_owned()));
    }
    let connect = async {
        let stream = TcpStream::connect((host, port)).await.step("rfb dial")?;
        stream.set_nodelay(true).step("rfb dial")?;
        RfbClient::from_stream(stream, options).await
    };
    timeout(options.timeout, connect)
        .await
        .map_err(|_| VncError::Timeout("rfb dial"))?
}

impl RfbClient {
    /// Complete the handshake on an established connection and start tracking.
    ///
    /// # Errors
    /// As [`dial_rfb`]; the connection is dropped.
    pub async fn from_stream<S>(stream: S, options: &RfbOptions) -> Result<Self, VncError>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut wire = Wire(reader);
        let handshake = handshake(&mut wire, &mut writer, options.password.as_ref());
        let size = timeout(options.timeout, handshake)
            .await
            .map_err(|_| VncError::Timeout("rfb handshake"))??;
        let tracker = FramebufferTracker::new(size.0.into(), size.1.into())?;
        let (console, mut queue) = Console::new(tracker);
        let console = Arc::new(console);
        let (end, ended) = watch::channel(false);

        let shared = Arc::clone(&console);
        tokio::spawn(async move {
            let writer = Mutex::new(writer);
            let err = tokio::select! {
                Err(err) = updates(&mut wire, &writer, &shared, size) => err,
                err = pump_input(&writer, &mut queue) => err,
            };
            if !matches!(err, VncError::Closed) {
                provide_telemetry::get_logger(Some(module_path!()))
                    .info(&format!("rfb_read_loop_ended error={err}"));
            }
            shared.close();
            drop((wire, writer));
            end.send_replace(true);
        });
        Ok(Self {
            console,
            ended,
            size,
        })
    }

    /// Framebuffer width.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.size.0.into()
    }

    /// Framebuffer height.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.size.1.into()
    }

    /// Wait until the connection has been released, by [`GraphicalSession::close`]
    /// or by the server.
    pub async fn ended(&self) {
        // Err means the loop is gone, which is the same news.
        let _ = self.ended.clone().wait_for(|ended| *ended).await;
    }
}

impl Drop for RfbClient {
    fn drop(&mut self) {
        self.console.close();
    }
}

impl GraphicalSession for RfbClient {
    /// The last screen received; still answers after the server has gone.
    fn screenshot(&self) -> Result<RgbaImage, GuiError> {
        Ok(self.console.screenshot())
    }

    fn inject_pointer(&self, x: i64, y: i64, button_mask: u8) -> Result<(), GuiError> {
        let event = encode_pointer_event(x, y, button_mask);
        Ok(self.console.inject(&event)?)
    }

    fn inject_key(&self, key_sym: u32, down: bool) -> Result<(), GuiError> {
        Ok(self.console.inject(&encode_key_event(key_sym, down))?)
    }

    /// Refuse further input and release the connection once what was already
    /// accepted has been delivered. Closing twice is a no-op.
    fn close(&self) -> Result<(), GuiError> {
        self.console.close();
        Ok(())
    }
}

/// Run the whole handshake; the result is the validated screen size.
async fn handshake<R, W>(
    wire: &mut Wire<R>,
    writer: &mut W,
    password: Option<&VncPassword>,
) -> Result<(u16, u16), VncError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let version = negotiate_version(wire, writer).await?;
    negotiate_security(wire, writer, version, password).await?;
    wire::send(writer, &[1], "rfb client init").await?; // shared
    let size = read_server_init(wire).await?;
    // Little-endian with blue lowest: BGRA on the wire.
    let format = encode_set_pixel_format(false, [16, 8, 0]);
    wire::send(writer, &format, "rfb set pixel format").await?;
    let encodings = encode_set_encodings([ENCODING_RAW, ENCODING_COPY_RECT]);
    wire::send(writer, &encodings, "rfb set encodings").await?;
    let request = encode_update_request(size, false);
    wire::send(writer, &request, "rfb update request").await?;
    Ok(size)
}

/// Agree a `ProtocolVersion`: 3.8 when offered, else whatever the server said.
pub(super) async fn negotiate_version<R, W>(
    wire: &mut Wire<R>,
    writer: &mut W,
) -> Result<[u8; 12], VncError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    const STEP: &str = "rfb protocol version";
    let server: [u8; 12] = wire.array().await.step(STEP)?;
    if !server.starts_with(b"RFB ") {
        let text = String::from_utf8_lossy(&server).into_owned();
        return Err(VncError::NotRfb(text));
    }
    let client = if names_version(&server, b"003.008") {
        *VERSION_38
    } else {
        server
    };
    wire::send(writer, &client, STEP).await?;
    Ok(client)
}

fn names_version(version: &[u8], wanted: &[u8]) -> bool {
    version.windows(wanted.len()).any(|part| part == wanted)
}

/// Complete the security handshake.
pub(super) async fn negotiate_security<R, W>(
    wire: &mut Wire<R>,
    writer: &mut W,
    version: [u8; 12],
    password: Option<&VncPassword>,
) -> Result<(), VncError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let is_38 = names_version(&version, b"003.008");
    if !is_38 && !names_version(&version, b"003.007") {
        // 3.3: the server dictates a single type as a u32.
        let dictated = u32::from_be_bytes(wire.array().await.step("rfb security type")?);
        return match password {
            _ if dictated == u32::from(SECURITY_NONE) => Ok(()),
            Some(password) if dictated == u32::from(SECURITY_VNC_AUTH) => {
                vnc_auth(wire, writer, password).await
            }
            _ => Err(VncError::UnsupportedSecurityType(dictated)),
        };
    }

    let [count] = wire.array().await.step("rfb security count")?;
    if count == 0 {
        return Err(VncError::NoSecurityTypes);
    }
    let mut offered = wire.bytes(count.into()).await.step("rfb security types")?;
    if offered.contains(&SECURITY_NONE) {
        wire::send(writer, &[SECURITY_NONE], "rfb security select").await?;
        // With type None, SecurityResult is 3.8 only; reading it on 3.7
        // would desynchronise.
        return if is_38 {
            read_security_result(wire).await
        } else {
            Ok(())
        };
    }
    if let Some(password) = password.filter(|_| offered.contains(&SECURITY_VNC_AUTH)) {
        wire::send(writer, &[SECURITY_VNC_AUTH], "rfb security select").await?;
        return vnc_auth(wire, writer, password).await;
    }
    offered.sort_unstable();
    let list: Vec<String> = offered.iter().map(ToString::to_string).collect();
    Err(VncError::SecurityNotOffered(list.join(", ")))
}

/// Answer a VNC authentication challenge. Every version reports the result.
async fn vnc_auth<R, W>(
    wire: &mut Wire<R>,
    writer: &mut W,
    password: &VncPassword,
) -> Result<(), VncError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let challenge = wire.array().await.step("rfb auth challenge")?;
    wire::send(writer, &password.respond(challenge), "rfb auth response").await?;
    read_security_result(wire).await
}

async fn read_security_result<R: AsyncRead + Unpin>(wire: &mut Wire<R>) -> Result<(), VncError> {
    let result: [u8; 4] = wire.array().await.step("rfb security result")?;
    if result == [0; 4] {
        Ok(())
    } else {
        Err(VncError::SecurityRejected)
    }
}

/// Read `ServerInit`, discarding the desktop name.
pub(super) async fn read_server_init<R: AsyncRead + Unpin>(
    wire: &mut Wire<R>,
) -> Result<(u16, u16), VncError> {
    let header = wire.array().await.step("rfb server init")?;
    let (size, name_len) = parse_server_init(&header)?;
    wire.skip(name_len).await.step("rfb desktop name")?;
    Ok(size)
}

/// Apply framebuffer updates until the session fails. Never returns `Ok`.
pub(super) async fn updates<R, W>(
    wire: &mut Wire<R>,
    writer: &Mutex<W>,
    console: &Console,
    size: (u16, u16),
) -> Result<Infallible, VncError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    const STEP: &str = "rfb server message";
    loop {
        let kind = wire.next_message().await.step(STEP)?;
        match kind {
            None => return Err(VncError::Closed),
            Some(SERVER_FRAMEBUFFER_UPDATE) => {}
            Some(other) => {
                wire::skip_server_message(wire, other).await?;
                continue;
            }
        }
        let [_, c0, c1] = wire.array().await.step(STEP)?;
        let count = u16::from_be_bytes([c0, c1]);
        if count > MAX_RECTS {
            return Err(VncError::TooManyRects(count));
        }
        for _ in 0..count {
            apply_rect(wire, console, size).await?;
        }
        let request = encode_update_request(size, true);
        wire::send(&mut *writer.lock().await, &request, "rfb update request").await?;
    }
}

/// Read one rectangle and draw it.
async fn apply_rect<R: AsyncRead + Unpin>(
    wire: &mut Wire<R>,
    console: &Console,
    size: (u16, u16),
) -> Result<(), VncError> {
    const STEP: &str = "rfb rectangle";
    let rect = Rect::parse(wire.array().await.step(STEP)?);
    if !rect.is_empty() {
        rect.check_inside((size.0.into(), size.1.into()))?;
    }
    match rect.encoding {
        // An empty rectangle names a source too.
        ENCODING_COPY_RECT => {
            let [x0, x1, y0, y1] = wire.array().await.step(STEP)?;
            if rect.is_empty() {
                return Ok(());
            }
            let from = (u16::from_be_bytes([x0, x1]), u16::from_be_bytes([y0, y1]));
            console.tracker().copy_rect(from, rect)
        }
        _ if rect.is_empty() => Ok(()),
        ENCODING_RAW => {
            let mut pixels = wire.bytes(rect.byte_len()).await.step(STEP)?;
            bgra_to_rgba(&mut pixels);
            console.tracker().apply_raw_update(
                rect.x.into(),
                rect.y.into(),
                rect.w.into(),
                rect.h.into(),
                &pixels,
            )
        }
        other => Err(VncError::Encoding(other)),
    }
}

/// Swap to RGBA in place. RFB carries no alpha, so every pixel is opaque.
pub(super) fn bgra_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
}
