// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A browser's console session (Go `ServeHumanRelay`).

use std::future::pending;
use std::io;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;
use tokio_util::io::StreamReader;
use tonic::transport::Channel;

use super::error::{Step, VncError};
use super::filter::{filter_rfb_input, RelayPrincipal};
use super::pressed::Pressed;
use super::proxy::{open_proxy_vnc, ProxyReader, ProxyWriter};
use super::wire::{self, WRITE_TIMEOUT};
use super::PolicyEngine;
use crate::wsalive::Alive;

/// How often the relay asks for an update, when it does: about 25 a second.
pub const DEFAULT_UPDATE_DRIVE_INTERVAL: Duration = Duration::from_millis(40);
/// How long a console may take to hear that everything was let go of, once its
/// viewer is gone.
pub(crate) const FAREWELL: Duration = Duration::from_secs(1);
/// How long the update driver waits for the browser's own first request.
pub const DRIVE_HANDSHAKE_WAIT: Duration = Duration::from_secs(10);
/// The update request the relay injects: incremental and the whole surface,
/// which the server clamps to its framebuffer.
pub const DRIVE_FBUR: [u8; 10] = [3, 1, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];

/// Largest WebSocket message accepted from a browser.
const READ_LIMIT: usize = 1 << 20;

/// Limits for the WebSocket given to [`serve_human_relay`].
#[must_use]
pub fn relay_websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(READ_LIMIT))
        .max_frame_size(Some(READ_LIMIT))
}

/// Relay a console between a browser and litevirt until either side ends,
/// dropping whatever input `policy` refuses ([`filter_rfb_input`]). What the
/// viewer holds down at the end is let go of.
///
/// `ws` is an upgraded connection: whoever upgraded it has authorised the
/// caller, refused cross-origin browsers and applied
/// [`relay_websocket_config`].
///
/// With `drive_updates`, the relay also requests an update at that interval
/// once the browser has made its first request. Browser clients such as noVNC
/// ask for one full screen and go quiet, and would otherwise freeze on it.
///
/// # Errors
/// [`VncError`] when litevirt refuses the stream or either side fails; the
/// WebSocket is closed with a matching code first.
pub async fn serve_human_relay<S>(
    ws: WebSocketStream<S>,
    channel: Channel,
    vm_name: &str,
    policy: Option<&(dyn PolicyEngine + Sync)>,
    who: &RelayPrincipal<'_>,
    drive_updates: Option<Duration>,
) -> Result<(), VncError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut ws = Alive::new(ws);
    let log = provide_telemetry::get_logger(Some(module_path!()));
    let (mut reader, mut writer) = match open_proxy_vnc(channel, vm_name).await {
        Ok(upstream) => upstream,
        Err(err) => {
            log.error(&format!("proxyvnc dial failed error={err}"));
            close(&mut ws, CloseCode::Error, "upstream unavailable").await;
            return Err(err);
        }
    };
    let pressed = Pressed::default();
    let result = {
        let (mut to_browser, from_browser) = (&mut ws).split();
        let ready = Notify::new();
        let mut upstream = writer.clone();
        let input = StreamReader::new(Box::pin(from_browser.map(payload)));
        // Whichever ends first ends the relay; dropping the others stops them.
        tokio::select! {
            ended = pump_screen(&mut reader, &mut to_browser) => ended,
            ended = filter_rfb_input(&mut upstream, input, policy, who, &pressed, || ready.notify_one()) => ended,
            () = drive(writer.clone(), &ready, drive_updates) => Ok(()),
        }
    };
    // Dropping the call would drop what is on its way; the console ends it.
    let letting_go = async {
        let _ = pressed.let_go(&mut writer).await;
        drop(writer);
    };
    let drawing = async { while let Some(Ok(_)) = reader.next().await {} };
    let _ = timeout(FAREWELL, async { tokio::join!(letting_go, drawing) }).await;
    match &result {
        Ok(()) => close(&mut ws, CloseCode::Normal, "eof").await,
        Err(err) => {
            log.error(&format!("human relay error={err}"));
            close(&mut ws, CloseCode::Error, "relay closed").await;
        }
    }
    result
}

/// Say goodbye, but never wait on a browser that is not reading.
async fn close<S>(ws: &mut Alive<WebSocketStream<S>>, code: CloseCode, reason: &'static str)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    // The browser may already be gone, which is as closed as it gets.
    let _ = timeout(WRITE_TIMEOUT, ws.send(Message::Close(Some(frame)))).await;
}

/// The RFB bytes in a WebSocket message; control frames carry none.
fn payload(message: Result<Message, WsError>) -> io::Result<Bytes> {
    match message.map_err(io::Error::other)? {
        Message::Binary(data) => Ok(data),
        Message::Text(text) => Ok(text.into()),
        _ => Ok(Bytes::new()),
    }
}

/// Move the console's screen to the browser.
async fn pump_screen<K>(reader: &mut ProxyReader, browser: &mut K) -> Result<(), VncError>
where
    K: Sink<Message, Error = WsError> + Unpin,
{
    const STEP: &str = "rfb relay to browser";
    while let Some(chunk) = reader.next().await {
        let chunk = chunk.step("rfb relay from litevirt")?;
        timeout(WRITE_TIMEOUT, browser.send(Message::Binary(chunk)))
            .await
            .map_err(|_| VncError::Timeout(STEP))?
            .map_err(io::Error::other)
            .step(STEP)?;
    }
    Ok(())
}

/// Keep updates coming. Never finishes: the relay ends when a pump does.
async fn drive(mut upstream: ProxyWriter, ready: &Notify, interval: Option<Duration>) {
    // Any earlier and the server would answer in its own pixel format.
    let interval = interval.filter(|interval| !interval.is_zero());
    if let Some(interval) = interval {
        if timeout(DRIVE_HANDSHAKE_WAIT, ready.notified())
            .await
            .is_ok()
        {
            while wire::send(&mut upstream, &DRIVE_FBUR, "rfb update request")
                .await
                .is_ok()
            {
                sleep(interval).await;
            }
        }
    }
    pending::<()>().await;
}
