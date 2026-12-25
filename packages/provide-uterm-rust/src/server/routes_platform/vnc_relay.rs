// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Moves RFB between a WebSocket and a console, dropping input its viewer may
//! not send.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use futures_util::stream::unfold;
use tokio::io::{split, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, Notify};
use tokio::time::{sleep, timeout};
use tokio_util::io::StreamReader;
use tokio_util::sync::PollSender;

use crate::policy::PolicyError;
use crate::server::{AppState, WsMessage, WsReader, WsSender};
use crate::vnc::{
    filter_rfb_input, PolicyEngine, ProxyReader, ProxyWriter, RelayPrincipal, StrictPolicyEngine,
    VncError, DEFAULT_UPDATE_DRIVE_INTERVAL, DRIVE_FBUR, DRIVE_HANDSHAKE_WAIT,
};

/// The most of the screen sent in one message.
const CHUNK: usize = 65_536;
/// How long either side may take to accept a message.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Messages waiting for the console.
const QUEUE: usize = 64;
/// How often the lease is looked at.
const LEASE_CHECK: Duration = Duration::from_secs(1);

type Reader = Pin<Box<dyn AsyncRead + Send>>;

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
    pump: Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send>>>,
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
                Ok(())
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

/// The policy of every console, for as long as the lease lasts.
struct WhileLeased<'a>(&'a AtomicBool);

impl PolicyEngine for WhileLeased<'_> {
    fn can_inject(
        &self,
        session_id: &str,
        lease_id: &str,
        principal_id: &str,
        principal_role: &str,
    ) -> Result<(), PolicyError> {
        let lease_id = if self.0.load(Ordering::Relaxed) {
            lease_id
        } else {
            ""
        };
        StrictPolicyEngine.can_inject(session_id, lease_id, principal_id, principal_role)
    }

    fn can_perform(
        &self,
        op: &str,
        role: &str,
        lease_owned: bool,
        session_active: bool,
    ) -> Result<(), PolicyError> {
        let lease_owned = lease_owned && self.0.load(Ordering::Relaxed);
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

/// Relays until either side ends.
pub(super) async fn relay(
    state: &AppState,
    viewer: &Viewer,
    console: Console,
    sender: &WsSender,
    reader: &mut WsReader,
) -> Result<(), VncError> {
    let Console {
        screen,
        mut input,
        pump,
    } = console;
    let leased = AtomicBool::new(true);
    let policy = WhileLeased(&leased);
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
    let driver = input.clone();
    let pump = async {
        match pump {
            Some(pump) => pump.await,
            None => std::future::pending().await,
        }
    };
    let input = filter_rfb_input(
        &mut input,
        StreamReader::new(messages),
        Some(&policy),
        &who,
        || ready.notify_one(),
    );
    tokio::select! {
        ended = show(screen, sender) => ended,
        ended = input => ended,
        ended = pump => ended.map_err(|source| VncError::Io { step: "rfb relay to console", source }),
        () = drive(driver, &ready) => Ok(()),
        () = watch_lease(state, viewer, &leased) => Ok(()),
    }
}

/// Takes the screen to the browser.
async fn show(mut screen: Reader, sender: &WsSender) -> Result<(), VncError> {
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

/// Notes the end of the lease, after which the viewer only watches. Never
/// ends.
async fn watch_lease(state: &AppState, viewer: &Viewer, leased: &AtomicBool) {
    loop {
        sleep(LEASE_CHECK).await;
        let lease = state
            .hub
            .get_rest_session(&viewer.worker_id, &viewer.hijack_id);
        // A hub too busy to answer has not taken the lease away.
        if let Ok(lease) = lease.await {
            leased.store(lease.is_some(), Ordering::Relaxed);
        }
    }
}
