// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One connection of the bridge, and the loop that reopens it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::sync::{mpsc, watch, Mutex};
use tokio::time::{interval_at, timeout, Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::tungstenite::Error as WsError;

use super::worker_link::{now_ts, Inner, Outbound, Queues};
use super::{BoxError, WORKER_REPLACED_CLOSE_CODE};
use crate::client::wsconn::{self, ClientStream};
use crate::client::{error_chain, WsConnectError};
use crate::controlchannel::{
    encode_control_frame, encode_terminal_data, is_control_frame, ws_bytes_to_channel_str, Chunk,
    Decoder, DecoderOptions, ProtocolError,
};
use crate::defaults;

/// Bound on writing one message to a hub that has stopped reading.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
/// Bound on the close frame of a connection that is over.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// Bound on the worker resuming after its connection ended.
const RESUME_TIMEOUT: Duration = Duration::from_secs(10);
/// Messages read ahead of the one being acted on. The reader keeps answering
/// pings while a slow terminal takes its input.
const READ_AHEAD_MESSAGES: usize = 16;
/// Ticks of the screen recorder per settle period, so a screen is taken within
/// a fifth of a period of falling due.
const SETTLE_TICKS: u32 = 5;
/// Close code of a hub that refuses a worker after accepting its socket.
const POLICY_VIOLATION: u16 = 1008;
/// Handshake refusals that no retry will change.
pub(super) const PERMANENT_STATUSES: [u16; 3] = [401, 403, 404];

/// Why a connection attempt or a connection ended.
#[derive(Debug, Error)]
pub enum LinkError {
    /// The connection could not be opened.
    #[error(transparent)]
    Connect(#[from] WsConnectError),
    /// The hub closed the connection.
    #[error("connection closed (code {code:?}, reason {reason:?})")]
    Closed {
        /// The close code, when the hub sent one.
        code: Option<u16>,
        /// The close reason, chosen by the hub.
        reason: String,
    },
    /// The hub closed the connection because another of the same worker
    /// arrived later.
    #[error("another worker took over this session")]
    Replaced,
    /// The hub stopped answering.
    #[error("{0} timed out")]
    Timeout(&'static str),
    /// Reading or writing failed.
    #[error("{0}")]
    Transport(String),
    /// The hub broke the inline control framing.
    #[error("invalid control channel: {0}")]
    Protocol(#[from] ProtocolError),
    /// The observer failed.
    #[error("{0}")]
    Observer(BoxError),
}

impl LinkError {
    /// Whether another attempt is pointless: the hub refuses the worker, or
    /// coming back would displace another, and that this one, for ever.
    #[must_use]
    pub fn is_permanent(&self) -> bool {
        match self {
            Self::Connect(WsConnectError::Refused(status)) => PERMANENT_STATUSES.contains(status),
            Self::Replaced => true,
            _ => false,
        }
    }
}

impl From<WsError> for LinkError {
    fn from(error: WsError) -> Self {
        match error {
            WsError::ConnectionClosed | WsError::AlreadyClosed => Self::Closed {
                code: None,
                reason: String::new(),
            },
            other => Self::Transport(error_chain(&other)),
        }
    }
}

type Writer = Mutex<SplitSink<ClientStream, Message>>;

/// What the bridge was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// Nothing: it goes on.
    No,
    /// To stop once what is queued has been sent.
    Finish,
    /// To stop.
    Now,
}

/// Resolves when the bridge is to stop at once, or was dropped.
async fn stopped(stop: &mut watch::Receiver<Stop>) {
    let _ = stop.wait_for(|stop| *stop == Stop::Now).await;
}

/// Resolves when the bridge is to stop, be it after what is queued.
async fn finishing(stop: &mut watch::Receiver<Stop>) {
    let _ = stop.wait_for(|stop| *stop != Stop::No).await;
}

/// Keeps the bridge connected until stopped or refused for good.
pub(super) async fn run(bridge: Arc<Inner>, mut stop: watch::Receiver<Stop>) {
    // Held for the whole run: only one connection ever drains the queues.
    let mut queues = bridge.queues.lock().await;
    let address = format!(
        "{}://{}",
        bridge.uri.scheme_str().unwrap_or_default(),
        bridge.uri.authority().map_or("", |a| a.as_str())
    );
    bridge.info("term_bridge_connecting", [("url", address.into())]);
    let mut attempt = 0usize;
    loop {
        bridge.observer.attempt_started();
        let outcome = connect_and_serve(&bridge, &mut queues, &mut stop, &mut attempt).await;
        bridge.observer.attempt_ended(outcome.as_ref().err());
        let Err(error) = outcome else {
            return;
        };
        if error.is_permanent() {
            if let LinkError::Connect(WsConnectError::Refused(status)) = &error {
                let status = ("status", (*status).into());
                bridge.error("term_bridge_permanent_error", [status]);
            } else {
                bridge.warn("term_bridge_replaced", []);
            }
            return;
        }
        let text = Value::from(error.to_string());
        bridge.warn(
            "term_bridge_disconnected",
            [("error", text), ("attempt", attempt.into())],
        );
        let delay = bridge.backoff.get(attempt).or(bridge.backoff.last());
        attempt = attempt.saturating_add(1);
        tokio::select! {
            () = finishing(&mut stop) => return,
            () = tokio::time::sleep(delay.copied().unwrap_or_default()) => {}
        }
    }
}

/// One attempt. `Ok` means the bridge is stopping.
async fn connect_and_serve(
    bridge: &Arc<Inner>,
    queues: &mut Queues,
    stop: &mut watch::Receiver<Stop>,
    attempt: &mut usize,
) -> Result<(), LinkError> {
    let dial = wsconn::connect(
        &bridge.uri,
        &bridge.headers,
        bridge.dial_timeout,
        bridge.max_ws_message_bytes,
    );
    let socket = tokio::select! {
        biased;
        () = finishing(stop) => return Ok(()),
        socket = dial => socket?,
    };
    bridge.observer.connected().map_err(LinkError::Observer)?;
    let end = serve(bridge, queues, stop, socket).await;
    // A hub at capacity accepts the socket and then closes it with 1008, as
    // does one that checks the worker's token only after accepting. That is
    // not a success, so it does not start the backoff over; nor is it
    // permanent, since capacity comes back.
    if !matches!(
        &end,
        Err(LinkError::Closed {
            code: Some(POLICY_VIOLATION),
            ..
        })
    ) {
        *attempt = 0;
    }
    end
}

/// Serves an open connection until it ends. The worker is always resumed
/// afterwards: the hub cannot do it over a closed socket.
async fn serve(
    bridge: &Arc<Inner>,
    queues: &mut Queues,
    stop: &mut watch::Receiver<Stop>,
    socket: ClientStream,
) -> Result<(), LinkError> {
    bridge.attach_session();
    let (writer, reader) = socket.split();
    let writer = Mutex::new(writer);
    let (inbound_tx, inbound_rx) = mpsc::channel(READ_AHEAD_MESSAGES);
    let (alive_tx, alive_rx) = watch::channel(());
    let replaced = AtomicBool::new(false);
    let mut finish = stop.clone();
    // Each loop only ends with what ended the connection; the first one wins.
    let end = tokio::select! {
        biased;
        () = stopped(stop) => Ok(()),
        error = act(bridge, inbound_rx) => Err(error),
        end = send(bridge, &mut queues.frames, &writer, &mut finish) => end,
        error = keep_alive(bridge, &writer, alive_rx) => Err(error),
        error = record_screens(bridge) => Err(error),
        never = read(reader, inbound_tx, alive_tx, &replaced) => match never {},
        never = beat(bridge) => match never {},
        never = push_snapshots(bridge, &mut queues.changes) => match never {},
    };
    // Whichever loop noticed first that the connection is over.
    let end = match end {
        Err(_) if replaced.load(Ordering::Relaxed) => Err(LinkError::Replaced),
        end => end,
    };
    if timeout(RESUME_TIMEOUT, bridge.set_hijacked(false))
        .await
        .is_err()
    {
        bridge.warn("term_bridge_resume_timeout", []);
    }
    let close = async { writer.lock().await.close().await };
    // The peer may be gone already; dropping the socket closes it regardless.
    let _ = timeout(CLOSE_TIMEOUT, close).await;
    end
}

async fn write(writer: &Writer, message: Message) -> Result<(), LinkError> {
    let write = async { writer.lock().await.send(message).await };
    timeout(WRITE_TIMEOUT, write)
        .await
        .map_err(|_| LinkError::Timeout("write"))?
        .map_err(LinkError::from)
}

/// Sends the greeting, then drains the queue. `Ok` once it is empty and the
/// bridge is finishing.
async fn send(
    bridge: &Arc<Inner>,
    frames: &mut mpsc::Receiver<Outbound>,
    writer: &Writer,
    stop: &mut watch::Receiver<Stop>,
) -> Result<(), LinkError> {
    for message in bridge.greeting() {
        send_one(bridge, message, writer).await?;
    }
    loop {
        tokio::select! {
            biased;
            // Never `None`: `bridge` holds a sender.
            Some(message) = frames.recv() => send_one(bridge, message, writer).await?,
            () = finishing(stop) => return Ok(()),
        }
    }
}

async fn send_one(
    bridge: &Arc<Inner>,
    message: Outbound,
    writer: &Writer,
) -> Result<(), LinkError> {
    let Some(payload) = encode(&message) else {
        // The hub would drop the connection over it.
        bridge.warn("send_loop_frame_too_large", []);
        return Ok(());
    };
    write(writer, Message::text(payload.as_str())).await?;
    bridge
        .observer
        .frame_sent(&payload, &message.into_frame())
        .map_err(LinkError::Observer)
}

/// The wire text of a message, or `None` when a control frame is larger than
/// the protocol allows.
pub(super) fn encode(message: &Outbound) -> Option<String> {
    match message {
        Outbound::Term(data) => Some(encode_terminal_data(data)),
        Outbound::Control(payload) => {
            Some(encode_control_frame(payload)).filter(|frame| is_control_frame(frame))
        }
    }
}

/// What the reader hands on: a message, or the end.
type Inbound = Result<String, LinkError>;

/// Reads the socket, keeping ahead of the messages being acted on.
async fn read(
    mut reader: SplitStream<ClientStream>,
    inbound: mpsc::Sender<Inbound>,
    alive: watch::Sender<()>,
    replaced: &AtomicBool,
) -> std::convert::Infallible {
    loop {
        let item = match reader.next().await {
            Some(Ok(message)) => {
                alive.send_replace(());
                match message {
                    Message::Text(text) => Ok(text.as_str().to_owned()),
                    Message::Binary(raw) => Ok(ws_bytes_to_channel_str(&raw)),
                    Message::Close(frame) => {
                        let code = frame.as_ref().map(|f| f.code.into());
                        let code_of_replaced = Some(WORKER_REPLACED_CLOSE_CODE);
                        replaced.store(code == code_of_replaced, Ordering::Relaxed);
                        Err(LinkError::Closed {
                            code,
                            reason: frame.map(|f| f.reason.to_string()).unwrap_or_default(),
                        })
                    }
                    _ => continue,
                }
            }
            Some(Err(error)) => Err(error.into()),
            None => Err(WsError::ConnectionClosed.into()),
        };
        let ended = item.is_err();
        // Messages before the end are still acted on, so the end goes through
        // the queue and is reported from there.
        let _ = inbound.send(item).await;
        if ended {
            return std::future::pending().await;
        }
    }
}

/// Decodes and acts on inbound messages, one at a time.
async fn act(bridge: &Arc<Inner>, mut inbound: mpsc::Receiver<Inbound>) -> LinkError {
    let mut decoder = Decoder::new(DecoderOptions {
        max_control_payload_bytes: bridge.max_ws_message_bytes,
        ..DecoderOptions::default()
    });
    while let Some(item) = inbound.recv().await {
        let result = match item {
            Ok(text) => act_on(bridge, &mut decoder, &text).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            return error;
        }
    }
    // Unreachable: the reader never drops its sender first.
    WsError::ConnectionClosed.into()
}

async fn act_on(bridge: &Arc<Inner>, decoder: &mut Decoder, text: &str) -> Result<(), LinkError> {
    let observer = &bridge.observer;
    observer.wire_received(text).map_err(LinkError::Observer)?;
    for chunk in decoder.feed(text)? {
        match chunk {
            Chunk::Data(data) => {
                observer
                    .input_received(&data)
                    .map_err(LinkError::Observer)?;
                bridge.send_keys(&data).await;
            }
            Chunk::Control(message) | Chunk::Garbled(message) => {
                observer
                    .control_received(&message)
                    .map_err(LinkError::Observer)?;
                bridge.dispatch(message).await;
            }
        }
    }
    Ok(())
}

/// Pings the hub, and ends the connection when nothing at all comes back.
async fn keep_alive(bridge: &Inner, writer: &Writer, mut alive: watch::Receiver<()>) -> LinkError {
    let (interval, answer) = bridge.keepalive;
    loop {
        tokio::time::sleep(interval).await;
        alive.mark_unchanged();
        if let Err(error) = write(writer, Message::Ping(Vec::new().into())).await {
            return error;
        }
        if timeout(answer, alive.changed()).await.is_err() {
            return LinkError::Timeout("keepalive ping");
        }
    }
}

/// Queues inline heartbeats, if configured.
async fn beat(bridge: &Arc<Inner>) -> std::convert::Infallible {
    let Some(period) = bridge.heartbeat_interval else {
        return std::future::pending().await;
    };
    let mut ticks = ticker(period);
    loop {
        ticks.tick().await;
        bridge.offer(Outbound::Control(Map::from_iter([
            ("type".to_owned(), "heartbeat".into()),
            ("ts".to_owned(), now_ts().into()),
        ])));
    }
}

/// Queues a snapshot once per burst of screen changes. A change that arrives
/// while one is being taken is due another.
async fn push_snapshots(
    bridge: &Arc<Inner>,
    changes: &mut watch::Receiver<u64>,
) -> std::convert::Infallible {
    while changes.changed().await.is_ok() {
        tokio::time::sleep(bridge.snapshot_debounce).await;
        changes.mark_unchanged();
        bridge.send_snapshot().await;
    }
    // Unreachable: `bridge` holds the sender.
    std::future::pending().await
}

/// Offers the observer the settled screen, if configured.
async fn record_screens(bridge: &Arc<Inner>) -> LinkError {
    if !bridge.record_screens {
        return std::future::pending().await;
    }
    let settle = Duration::from_secs_f64(defaults::RECORDED_SCREEN_SETTLE_S);
    let mut ticks = ticker(settle / SETTLE_TICKS);
    loop {
        ticks.tick().await;
        let offered = bridge.observer.record_settled_screen(&|| bridge.snapshot());
        if let Err(error) = offered {
            return LinkError::Observer(error);
        }
    }
}

fn ticker(period: Duration) -> tokio::time::Interval {
    let mut ticks = interval_at(Instant::now() + period, period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticks
}
