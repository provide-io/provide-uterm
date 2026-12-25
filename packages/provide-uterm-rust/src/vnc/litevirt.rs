// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A headless client for a litevirt console (Go `LitevirtAIClient`).

use std::convert::Infallible;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch, Mutex};
use tokio::time::timeout;
use tokio_util::io::StreamReader;
use tonic::transport::Channel;

use super::console::{pump_input, Console};
use super::error::{Step, VncError};
use super::proxy::open_proxy_vnc;
use super::rfb::{
    encode_key_event, encode_pointer_event, encode_set_encodings, encode_set_pixel_format,
    encode_update_request, parse_server_init, Rect, ENCODING_RAW, SECURITY_NONE, SERVER_BELL,
    SERVER_COLOUR_MAP, SERVER_CUT_TEXT, SERVER_FRAMEBUFFER_UPDATE, VERSION_38,
};
use super::tracker::FramebufferTracker;
use super::wire::{self, Wire};
use super::{MAX_CUT_TEXT, MAX_NAME_LEN};
use crate::gui::{GraphicalSession, GuiError, RgbaImage};

/// Screen reported until the server announces its own.
const DEFAULT_SIZE: (i64, i64) = (1920, 1080);

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Taken by the one run of the session loop.
struct Transport {
    reader: Reader,
    writer: Writer,
    queue: mpsc::Receiver<Vec<u8>>,
}

type Readiness = Option<Result<(), Arc<VncError>>>;

/// An agent's view of a litevirt console.
///
/// Nothing moves until [`run_handshake_and_loop`](Self::run_handshake_and_loop)
/// runs, normally on its own task, with
/// [`wait_ready`](Self::wait_ready) reporting how the handshake went.
pub struct LitevirtAiClient {
    console: Console,
    transport: StdMutex<Option<Transport>>,
    ready: watch::Sender<Readiness>,
}

impl std::fmt::Debug for LitevirtAiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LitevirtAiClient").finish_non_exhaustive()
    }
}

impl LitevirtAiClient {
    /// Open the console of `vm_name` on a litevirt connection.
    ///
    /// # Errors
    /// [`VncError::InvalidParameter`] for a name that is not visible ASCII;
    /// [`VncError::Litevirt`] or [`VncError::Timeout`] when litevirt refuses
    /// the stream.
    pub async fn connect(channel: Channel, vm_name: &str) -> Result<Self, VncError> {
        let (reader, writer) = open_proxy_vnc(channel, vm_name).await?;
        Self::from_transport(StreamReader::new(reader), writer)
    }

    /// A client over any byte stream carrying a console.
    ///
    /// # Errors
    /// None in practice; the initial screen is a valid size.
    pub fn from_transport<R, W>(reader: R, writer: W) -> Result<Self, VncError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let tracker = FramebufferTracker::new(DEFAULT_SIZE.0, DEFAULT_SIZE.1)?;
        let (console, queue) = Console::new(tracker);
        Ok(Self {
            console,
            transport: StdMutex::new(Some(Transport {
                reader: Box::new(reader),
                writer: Box::new(writer),
                queue,
            })),
            ready: watch::Sender::new(None),
        })
    }

    /// Wait up to `limit` for the handshake to finish.
    ///
    /// # Errors
    /// [`VncError::Session`] with the reason the session failed, or
    /// [`VncError::Timeout`].
    pub async fn wait_ready(&self, limit: Duration) -> Result<(), VncError> {
        let mut ready = self.ready.subscribe();
        let outcome = match timeout(limit, ready.wait_for(Option::is_some)).await {
            Err(_) => return Err(VncError::Timeout("litevirt handshake")),
            Ok(outcome) => outcome.ok().and_then(|outcome| outcome.clone()),
        };
        match outcome {
            Some(Ok(())) => Ok(()),
            Some(Err(err)) => Err(VncError::Session(err)),
            None => Err(VncError::Closed),
        }
    }

    /// The first outcome stands.
    fn mark_ready(&self, outcome: Result<(), Arc<VncError>>) {
        self.ready.send_if_modified(|ready| {
            let first = ready.is_none();
            if first {
                *ready = Some(outcome);
            }
            first
        });
    }

    /// Complete the handshake, then track the screen until the session ends;
    /// the result is why it ended ([`VncError::Closed`] after
    /// [`GraphicalSession::close`]).
    pub async fn run_handshake_and_loop(&self) -> Arc<VncError> {
        let transport = self
            .transport
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(transport) = transport else {
            return Arc::new(VncError::AlreadyRunning);
        };
        let Err(err) = self.run(transport).await;
        let err = Arc::new(err);
        self.console.close();
        self.mark_ready(Err(Arc::clone(&err)));
        err
    }

    async fn run(&self, transport: Transport) -> Result<Infallible, VncError> {
        let Transport {
            reader,
            mut writer,
            mut queue,
        } = transport;
        let mut wire = Wire(reader);
        let size = tokio::select! {
            size = self.handshake(&mut wire, &mut writer) => size?,
            () = self.console.closing() => return Err(VncError::Closed),
        };
        let writer = Mutex::new(writer);
        tokio::select! {
            ended = updates(&mut wire, &writer, &self.console, size) => ended,
            err = pump_input(&writer, &mut queue) => Err(err),
        }
    }

    async fn handshake(
        &self,
        wire: &mut Wire<Reader>,
        writer: &mut Writer,
    ) -> Result<(u16, u16), VncError> {
        let size = negotiate(wire, writer).await?;
        *self.console.tracker() = FramebufferTracker::new(size.0.into(), size.1.into())?;
        self.mark_ready(Ok(()));

        // Big-endian with red highest: RGB and a padding byte on the wire.
        let mut setup = encode_set_pixel_format(true, [24, 16, 8]).to_vec();
        setup.extend(encode_set_encodings([ENCODING_RAW]));
        wire::send(writer, &setup, "rfb set pixel format").await?;
        let request = encode_update_request(size, false);
        wire::send(writer, &request, "rfb update request").await?;
        Ok(size)
    }
}

impl GraphicalSession for LitevirtAiClient {
    /// The last screen received; blank before the handshake completes.
    fn screenshot(&self) -> Result<RgbaImage, GuiError> {
        Ok(self.console.screenshot())
    }

    /// Input given before the handshake completes is delivered after it.
    fn inject_pointer(&self, x: i64, y: i64, button_mask: u8) -> Result<(), GuiError> {
        let event = encode_pointer_event(x, y, button_mask);
        Ok(self.console.inject(&event)?)
    }

    /// Input given before the handshake completes is delivered after it.
    fn inject_key(&self, key_sym: u32, down: bool) -> Result<(), GuiError> {
        Ok(self.console.inject(&encode_key_event(key_sym, down))?)
    }

    /// End the session loop, releasing the stream.
    fn close(&self) -> Result<(), GuiError> {
        self.console.close();
        Ok(())
    }
}

/// `ProtocolVersion` to `ServerInit`, with security type None only.
async fn negotiate(wire: &mut Wire<Reader>, writer: &mut Writer) -> Result<(u16, u16), VncError> {
    let version: [u8; 12] = wire.array().await.step("rfb protocol version")?;
    if !version.starts_with(b"RFB ") {
        let text = String::from_utf8_lossy(&version).into_owned();
        return Err(VncError::NotRfb(text));
    }
    wire::send(writer, VERSION_38, "rfb protocol version").await?;

    let [count] = wire.array().await.step("rfb security count")?;
    if count == 0 {
        return Err(refusal(wire).await?);
    }
    let mut offered = wire.bytes(count.into()).await.step("rfb security types")?;
    if !offered.contains(&SECURITY_NONE) {
        offered.sort_unstable();
        let list: Vec<String> = offered.iter().map(ToString::to_string).collect();
        return Err(VncError::SecurityNotOffered(list.join(", ")));
    }
    wire::send(writer, &[SECURITY_NONE], "rfb security select").await?;
    let result: [u8; 4] = wire.array().await.step("rfb security result")?;
    if result != [0; 4] {
        return Err(VncError::SecurityRejected);
    }

    wire::send(writer, &[1], "rfb client init").await?; // shared
    let header = wire.array().await.step("rfb server init")?;
    let (size, name_len) = parse_server_init(&header)?;
    wire.skip(name_len).await.step("rfb desktop name")?;
    Ok(size)
}

/// The reason a server gives instead of a list of security types.
async fn refusal(wire: &mut Wire<Reader>) -> Result<VncError, VncError> {
    const STEP: &str = "rfb refusal reason";
    let len = u32::from_be_bytes(wire.array().await.step(STEP)?);
    if len > MAX_NAME_LEN {
        return Err(VncError::ConnectionFailed("reason too long".to_owned()));
    }
    let reason = wire.bytes(len as usize).await.step(STEP)?;
    let reason = String::from_utf8_lossy(&reason);
    Ok(VncError::ConnectionFailed(
        reason.escape_debug().to_string(),
    ))
}

/// Follow server messages until the session fails. Never returns `Ok`.
async fn updates(
    wire: &mut Wire<Reader>,
    writer: &Mutex<Writer>,
    console: &Console,
    size: (u16, u16),
) -> Result<Infallible, VncError> {
    const STEP: &str = "rfb server message";
    loop {
        match wire.next_message().await.step(STEP)? {
            None => return Err(VncError::Closed),
            Some(SERVER_FRAMEBUFFER_UPDATE) => {
                let [_, c0, c1] = wire.array().await.step(STEP)?;
                for _ in 0..u16::from_be_bytes([c0, c1]) {
                    apply_rect(wire, console, size).await?;
                }
                let request = encode_update_request(size, true);
                wire::send(&mut *writer.lock().await, &request, "rfb update request").await?;
            }
            Some(SERVER_COLOUR_MAP) => {
                let [.., n0, n1]: [u8; 5] = wire.array().await.step(STEP)?;
                let entries = u32::from(u16::from_be_bytes([n0, n1]));
                wire.skip(entries * 6).await.step(STEP)?;
            }
            Some(SERVER_BELL) => {}
            Some(SERVER_CUT_TEXT) => {
                let [_, _, _, len @ ..]: [u8; 7] = wire.array().await.step(STEP)?;
                let len = u32::from_be_bytes(len);
                if len > MAX_CUT_TEXT {
                    return Err(VncError::CutTextTooLarge(len));
                }
                wire.skip(len).await.step(STEP)?;
            }
            Some(other) => return Err(VncError::ServerMessage(other)),
        }
    }
}

/// Read one raw rectangle and draw it.
async fn apply_rect(
    wire: &mut Wire<Reader>,
    console: &Console,
    size: (u16, u16),
) -> Result<(), VncError> {
    const STEP: &str = "rfb rectangle";
    let rect = Rect::parse(wire.array().await.step(STEP)?);
    if rect.encoding != ENCODING_RAW {
        return Err(VncError::Encoding(rect.encoding));
    }
    rect.check_inside(size)?;
    if rect.is_empty() {
        let Rect { x, y, w, h, .. } = rect;
        return Err(VncError::RectOutOfBounds { x, y, w, h });
    }
    let mut pixels = wire.bytes(rect.byte_len()).await.step(STEP)?;
    // The fourth byte is padding, not alpha: left at the zero servers send, it
    // would make every pixel of a screenshot invisible.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    console.tracker().apply_raw_update(
        rect.x.into(),
        rect.y.into(),
        rect.w.into(),
        rect.h.into(),
        &pixels,
    )
}
