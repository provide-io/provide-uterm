// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Moves RFB between a WebSocket and a console, dropping input its viewer may
//! not send.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use futures_util::stream::unfold;
use tokio::io::{split, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, Notify};
use tokio::time::{sleep, timeout};
use tokio_util::io::StreamReader;
use tokio_util::sync::PollSender;

use crate::hub::{SessionEnd, TermHub};
use crate::policy::PolicyError;
use crate::server::{AppState, WsMessage, WsReader, WsSender};
use crate::vnc::{
    filter_rfb_input, PolicyEngine, Pressed, ProxyReader, ProxyWriter, RelayPrincipal,
    StrictPolicyEngine, VncError, DEFAULT_UPDATE_DRIVE_INTERVAL, DRIVE_FBUR, DRIVE_HANDSHAKE_WAIT,
    FAREWELL,
};

/// The most of the screen sent in one message.
const CHUNK: usize = 65_536;
/// How long either side may take to accept a message.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Messages waiting for the console.
const QUEUE: usize = 64;
/// How often the lease is looked at while the viewer says nothing.
const LEASE_CHECK: Duration = Duration::from_millis(100);

type Reader = Pin<Box<dyn AsyncRead + Send>>;
type Pump = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

/// Who is watching.
pub(super) struct Viewer {
    pub(super) worker_id: String,
    pub(super) hijack_id: String,
    pub(super) subject: String,
    pub(super) role: &'static str,
}

/// An open connection to a console.
pub(super) struct Console {
    screen: Reader,
    input: Input,
    /// What takes the input queue to a plain connection.
    pump: Option<Pump>,
}

impl Console {
    /// A connection that speaks RFB itself.
    pub(super) fn stream(stream: impl AsyncRead + AsyncWrite + Send + 'static) -> Self {
        let (screen, mut writer) = split(stream);
        let (sender, mut queue) = mpsc::channel::<Bytes>(QUEUE);
        Self {
            screen: Box::pin(screen),
            input: Input::Queue(PollSender::new(sender)),
            pump: Some(Box::pin(async move {
                while let Some(message) = queue.recv().await {
                    let write = async {
                        writer.write_all(&message).await?;
                        writer.flush().await
                    };
                    let late = |_| io::Error::from(io::ErrorKind::TimedOut);
                    timeout(WRITE_TIMEOUT, write).await.map_err(late)??;
                }
                writer.shutdown().await
            })),
        }
    }

    pub(super) fn litevirt((screen, input): (ProxyReader, ProxyWriter)) -> Self {
        Self {
            screen: Box::pin(StreamReader::new(screen)),
            input: Input::Litevirt(input),
            pump: None,
        }
    }
}

/// A console's input. A write is one whole message, so two writers never mix.
#[derive(Clone)]
enum Input {
    Queue(PollSender<Bytes>),
    Litevirt(ProxyWriter),
}

impl AsyncWrite for Input {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        message: &[u8],
    ) -> Poll<io::Result<usize>> {
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        match &mut *self {
            Self::Queue(queue) => {
                ready!(queue.poll_reserve(context)).map_err(gone)?;
                let sent = queue.send_item(Bytes::copy_from_slice(message));
                Poll::Ready(sent.map(|()| message.len()).map_err(gone))
            }
            Self::Litevirt(writer) => Pin::new(writer).poll_write(context, message),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// The policy of every console, for as long as the lease lasts. It is looked at
/// each time.
struct WhileLeased<'a> {
    hub: &'a TermHub,
    viewer: &'a Viewer,
}

impl WhileLeased<'_> {
    fn holds(&self) -> bool {
        let Viewer {
            worker_id,
            hijack_id,
            ..
        } = self.viewer;
        self.hub.check_hijack_valid(worker_id, hijack_id)
    }

    /// Lets go of what the viewer holds down once the lease has ended, if he
    /// says nothing more himself. Never ends.
    async fn watch(&self, pressed: &Pressed, mut console: Input) {
        loop {
            sleep(LEASE_CHECK).await;
            if !self.holds() {
                // One that takes nothing any more ends the relay by itself.
                let _ = pressed.let_go(&mut console).await;
            }
        }
    }
}

impl PolicyEngine for WhileLeased<'_> {
    fn can_inject(
        &self,
        session_id: &str,
        lease_id: &str,
        principal_id: &str,
        principal_role: &str,
    ) -> Result<(), PolicyError> {
        let lease_id = if self.holds() { lease_id } else { "" };
        StrictPolicyEngine.can_inject(session_id, lease_id, principal_id, principal_role)
    }

    fn can_perform(
        &self,
        op: &str,
        role: &str,
        lease_owned: bool,
        session_active: bool,
    ) -> Result<(), PolicyError> {
        let lease_owned = lease_owned && self.holds();
        StrictPolicyEngine.can_perform(op, role, lease_owned, session_active)
    }
}

/// The RFB bytes of a message. A text message has one byte a character, and
/// one that cannot is dropped: guessing would garble all that follows.
fn payload(message: WsMessage) -> Bytes {
    match message {
        WsMessage::Binary(data) => data,
        WsMessage::Text(text) => {
            let bytes: Result<Vec<u8>, _> = text.chars().map(u8::try_from).collect();
            bytes.unwrap_or_default().into()
        }
    }
}

/// Relays until either side or the session ends, and lets go of what the viewer holds down.
pub(super) async fn relay(
    state: &AppState,
    viewer: &Viewer,
    end: &SessionEnd,
    console: Console,
    sender: &WsSender,
    reader: &mut WsReader,
) -> Result<(), VncError> {
    let Console {
        mut screen,
        mut input,
        mut pump,
    } = console;
    let policy = WhileLeased {
        hub: &state.hub,
        viewer,
    };
    let pressed = Pressed::default();
    let who = RelayPrincipal {
        session_id: &viewer.hijack_id,
        lease_id: &viewer.hijack_id,
        principal_id: &viewer.subject,
        principal_role: viewer.role,
    };
    let messages = Box::pin(unfold(reader, |reader| async move {
        let message = reader.next().await?;
        Some((Ok::<_, io::Error>(payload(message)), reader))
    }));
    let ready = Notify::new();
    let (driver, watcher) = (input.clone(), input.clone());
    let pumped = async {
        let Some(running) = &mut pump else {
            return std::future::pending().await;
        };
        let ended = running.await;
        pump = None;
        ended
    };
    let filtered = filter_rfb_input(
        &mut input,
        StreamReader::new(messages),
        Some(&policy),
        &who,
        &pressed,
        || ready.notify_one(),
    );
    let ended = tokio::select! {
        ended = show(&mut screen, sender) => ended,
        ended = filtered => ended,
        ended = pumped => ended.map_err(|source| VncError::Io { step: "rfb relay to console", source }),
        () = drive(driver, &ready) => Ok(()),
        () = policy.watch(&pressed, watcher) => Ok(()),
        () = end.ended() => Ok(()),
    };
    let _ = timeout(FAREWELL, farewell(&pressed, input, pump, screen)).await;
    ended
}

/// Lets go of what a viewer who left holds down and ends the connection in
/// order. To drop it while the console is still drawing would reset it, and the
/// console would lose what it has not read yet: his last keys, or their release.
async fn farewell(pressed: &Pressed, mut input: Input, pump: Option<Pump>, mut screen: Reader) {
    let letting_go = async {
        // One that takes nothing any more has let go of everything.
        let _ = pressed.let_go(&mut input).await;
        // Nothing more comes, which ends the pump, and that this direction.
        drop(input);
    };
    let pumping = async {
        if let Some(pump) = pump {
            let _ = pump.await;
        }
    };
    // Meanwhile, for one that is held up drawing reads nothing.
    let drawing = async {
        let _ = tokio::io::copy(&mut screen, &mut tokio::io::sink()).await;
    };
    tokio::join!(letting_go, pumping, drawing);
}

/// Takes the screen to the browser.
async fn show(screen: &mut Reader, sender: &WsSender) -> Result<(), VncError> {
    const STEP: &str = "rfb relay to browser";
    let failed = |source| VncError::Io { step: STEP, source };
    let mut chunk = vec![0; CHUNK];
    loop {
        let length = screen.read(&mut chunk).await.map_err(failed)?;
        let Some(read) = chunk.get(..length).filter(|read| !read.is_empty()) else {
            return Ok(());
        };
        let sent = sender.send_binary(Bytes::copy_from_slice(read));
        let sent = timeout(WRITE_TIMEOUT, sent).await;
        let sent = sent.map_err(|_| VncError::Timeout(STEP))?;
        if sent.is_err() {
            // The browser is gone, which is how most relays end.
            return Ok(());
        }
    }
}

/// Keeps asking for updates once the browser has asked for its first. Browser
/// clients ask for one screen and go quiet. Never ends.
async fn drive(mut console: Input, ready: &Notify) {
    // Any earlier and the console would answer in its own pixel format.
    let asked = timeout(DRIVE_HANDSHAKE_WAIT, ready.notified()).await;
    if asked.is_ok() {
        while console.write_all(&DRIVE_FBUR).await.is_ok() {
            sleep(DEFAULT_UPDATE_DRIVE_INTERVAL).await;
        }
    }
    std::future::pending::<()>().await;
}
