// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The terminal `uterm watch` runs on, and the connection it shows.

use std::io::{self, IsTerminal as _, Read, Write};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Map, Value};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::http::{header::AUTHORIZATION, HeaderMap, HeaderValue};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use super::watchmodel::{parse_http_frames, Key, Layout, WatchModel};
use super::watchview::render;
use super::CliError;
use crate::client::wsconn::{connect, parse_ws_url, WsConnectError};
use crate::defaults::WS_OPEN_TIMEOUT;
use crate::serverauth::ssh_key_text::without_controls;
use crate::tunnelclient::{PtyError, PtySource as _, TtyProxy};
use crate::wsalive::Alive;

/// Events read ahead of the view.
const QUEUE: usize = 256;
/// The alternate screen, no cursor, no wrapping.
const ENTER: &str = "\u{1b}[?1049h\u{1b}[?25l\u{1b}[?7l";
const LEAVE: &str = "\u{1b}[?7h\u{1b}[?25h\u{1b}[?1049l";

/// What the connection has to tell.
#[derive(Debug, PartialEq)]
enum Event {
    Connected,
    Frame(Map<String, Value>),
    Disconnected(String),
}

/// Reads the tunnel's frames until the connection ends or nobody listens. What
/// the server said when it closed is told; often that is nothing at all.
async fn read_frames(
    url: &str,
    token: &str,
    max_message_bytes: usize,
    events: mpsc::Sender<Event>,
) -> Result<String, WsConnectError> {
    let uri = parse_ws_url(url)?;
    let mut headers = HeaderMap::new();
    if !token.is_empty() {
        let mut bearer = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| WsConnectError::Failed("the token is not a header value".to_owned()))?;
        bearer.set_sensitive(true);
        headers.insert(AUTHORIZATION, bearer);
    }
    let timeout = Duration::from_secs_f64(WS_OPEN_TIMEOUT);
    let socket = connect(&uri, &headers, timeout, max_message_bytes).await?;
    let mut socket = Alive::new(socket);
    if events.send(Event::Connected).await.is_err() {
        return Ok(String::new());
    }
    while let Some(message) = socket.next().await {
        match message {
            Ok(Message::Text(text)) => {
                for frame in parse_http_frames(&text) {
                    if events.send(Event::Frame(frame)).await.is_err() {
                        // The view is gone; the server is told, if it listens.
                        let _ = socket.close().await;
                        return Ok(String::new());
                    }
                }
            }
            // Pongs are queued while reading and need a flush to leave.
            Ok(Message::Ping(_)) => {
                if socket.flush().await.is_err() {
                    break;
                }
            }
            Ok(Message::Close(close)) => {
                let why = close.map(|close| without_controls(&close.reason));
                return Ok(why.unwrap_or_default().trim().to_owned());
            }
            Ok(_) => {}
            Err(error) => return Err(WsConnectError::Failed(error.to_string())),
        }
    }
    Ok(String::new())
}

/// The keys in what a terminal sent at once.
fn parse_keys(input: &[u8]) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut rest = input;
    while let Some((first, after)) = rest.split_first() {
        rest = after;
        keys.extend(match first {
            b'q' | 0x03 => Some(Key::Quit),
            b'l' => Some(Key::Layout),
            b'f' => Some(Key::Filter),
            b'k' => Some(Key::Up),
            b'j' => Some(Key::Down),
            b'\r' | b'\n' => Some(Key::Enter),
            0x1b => match after.split_first() {
                Some((b'[' | b'O', sequence)) => {
                    let end = sequence.iter().position(|b| (0x40..=0x7e).contains(b));
                    let (key, left) = match end.and_then(|end| sequence.split_at_checked(end)) {
                        Some((parameters, [last, left @ ..])) => {
                            let key = match last {
                                _ if !parameters.is_empty() => None,
                                b'A' => Some(Key::Up),
                                b'B' => Some(Key::Down),
                                _ => None,
                            };
                            (key, left)
                        }
                        _ => (None, &[][..]),
                    };
                    rest = left;
                    key
                }
                _ => Some(Key::Escape),
            },
            _ => None,
        });
    }
    keys
}

fn read_keys(mut input: impl Read, keys: &mpsc::Sender<Key>) {
    let mut buffer = [0u8; 256];
    loop {
        match input.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Ok(0) | Err(_) => return,
            Ok(read) => {
                for key in parse_keys(buffer.get(..read).unwrap_or_default()) {
                    if keys.blocking_send(key).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// The view as what redraws a terminal, without a flicker.
fn paint(model: &WatchModel) -> String {
    let mut out = String::from("\u{1b}[H");
    for (at, line) in render(model).iter().enumerate() {
        if at > 0 {
            out.push_str("\r\n");
        }
        out.push_str(line);
        out.push_str("\u{1b}[K");
    }
    out.push_str("\u{1b}[J");
    out
}

/// Shows what the connection tells until the user leaves.
async fn show(
    tty: &TtyProxy,
    mut model: WatchModel,
    mut events: mpsc::Receiver<Event>,
) -> io::Result<()> {
    let (key_sender, mut keys) = mpsc::channel(QUEUE);
    let input = tty.reader().map_err(io::Error::other)?;
    // A plain thread: a read of the terminal cannot be cancelled.
    std::thread::Builder::new()
        .name("uterm-watch-keys".to_owned())
        .spawn(move || read_keys(input, &key_sender))?;
    let mut output = tty.writer().map_err(io::Error::other)?;
    let mut resized = signal(SignalKind::window_change())?;
    let mut receiving = true;
    while !model.quitting() {
        output.write_all(paint(&model).as_bytes())?;
        output.flush()?;
        tokio::select! {
            key = keys.recv() => model.key(key.unwrap_or(Key::Quit)),
            event = events.recv(), if receiving => {
                receiving = event.is_some();
                let mut next = event;
                // Whatever else is there already is one redraw.
                while let Some(event) = next {
                    match event {
                        Event::Connected => model.set_connection(Ok(())),
                        Event::Frame(frame) => model.frame(&frame),
                        Event::Disconnected(why) => model.set_connection(Err(why)),
                    }
                    next = events.try_recv().ok();
                }
            }
            _ = resized.recv() => {
                let (cols, rows) = tty.term_size();
                model.resize(cols, rows);
            }
        }
    }
    Ok(())
}

/// Puts the terminal back, whatever happened on it.
struct Screen<'a>(&'a TtyProxy);

impl Screen<'_> {
    fn write(&self, text: &str) -> io::Result<()> {
        let mut output = self.0.writer().map_err(io::Error::other)?;
        output.write_all(text.as_bytes())?;
        output.flush()
    }
}

impl Drop for Screen<'_> {
    fn drop(&mut self) {
        // There is nobody left to tell.
        let _ = self.write(LEAVE);
        let _ = self.0.close();
    }
}

/// Watches the tunnel at `url` until the user leaves or `shutdown`.
pub(super) async fn watch(
    id: String,
    url: &str,
    layout: Layout,
    token: &str,
    max_message_bytes: usize,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    parse_ws_url(url).map_err(|e| CliError::Failed(e.to_string()))?;
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err(PtyError::NotATty.into());
    }
    watch_on(
        &TtyProxy::new()?,
        id,
        url,
        layout,
        token,
        max_message_bytes,
        shutdown,
    )
    .await
}

async fn watch_on(
    tty: &TtyProxy,
    id: String,
    url: &str,
    layout: Layout,
    token: &str,
    max_message_bytes: usize,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    let (cols, rows) = tty.start()?;
    let mut model = WatchModel::new(id, layout);
    model.resize(cols, rows);
    let screen = Screen(tty);
    screen.write(ENTER)?;
    let (sender, events) = mpsc::channel(QUEUE);
    let connection = async {
        let ended = read_frames(url, token, max_message_bytes, sender.clone()).await;
        let why = ended.unwrap_or_else(|error| match error {
            WsConnectError::Refused { why, .. } => why,
            error => error.to_string(),
        });
        // The view may be gone.
        let _ = sender.send(Event::Disconnected(why)).await;
        std::future::pending::<()>().await;
    };
    tokio::select! {
        shown = show(tty, model, events) => Ok(shown?),
        () = connection => Ok(()),
        () = shutdown.cancelled() => Ok(()),
    }
}

#[cfg(test)]
#[path = "watchterm_tests.rs"]
mod tests;
