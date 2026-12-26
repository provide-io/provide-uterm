// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/tunnel/{worker_id}`: the binary connection of a tunnel agent.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use tokio::time::{interval_at, Instant, MissedTickBehavior};

use super::frame::TunnelMessage;
use super::share::{agent_of, Credentials};
use crate::bridge::{InputMode, WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON};
use crate::frames::{
    make_term_frame, make_worker_connected_frame, make_worker_disconnected_frame, Frame,
};
use crate::hub::{Arrival, Event, HubError, SocketError, TunnelSender, WorkerConn, WorkerSocket};
use crate::pycompat::{dumps_map, DumpsOptions};
use crate::server::ws_worker::see_through;
use crate::server::{
    log_info, log_warn, ApiError, AppState, WorkerId, WsMessage, WsReader, WsSender, WsUpgrade,
};
use crate::transports::Utf8Decoder;
use crate::tunnelclient::{encode_frame, CHANNEL_DATA, CHANNEL_HTTP, FLAG_DATA};

/// How often lapsed leases on the session are looked for.
const LEASE_SWEEP: Duration = Duration::from_secs(1);
/// The close code for a tunnel that there is no room for.
const POLICY: u16 = 1008;

struct TunnelSocket(WsSender);

#[async_trait]
impl WorkerSocket for TunnelSocket {
    async fn send_text(&self, payload: &str) -> Result<(), SocketError> {
        self.0.send_text(payload).await
    }

    async fn close(&self, code: u16, reason: &str) -> Result<(), SocketError> {
        self.0.close(code, reason).await
    }

    fn tunnel(&self) -> Option<&dyn TunnelSender> {
        Some(self)
    }
}

#[async_trait]
impl TunnelSender for TunnelSocket {
    async fn send_input(&self, data: &str) -> Result<(), SocketError> {
        let frame = encode_frame(CHANNEL_DATA, data.as_bytes(), FLAG_DATA);
        self.0.send_binary(frame).await
    }

    async fn send_http_control(&self, msg: &Event) -> Result<(), SocketError> {
        let payload = dumps_map(msg, &DumpsOptions::WIRE);
        let frame = encode_frame(CHANNEL_HTTP, payload.as_bytes(), FLAG_DATA);
        self.0.send_binary(frame).await
    }
}

/// Accepts a tunnel agent. The route has already authenticated somebody; the
/// agent must hold a token for this very tunnel as well.
pub(super) async fn connect(
    State(state): State<AppState>,
    WorkerId(id): WorkerId,
    caller: Credentials,
    upgrade: WsUpgrade,
) -> Response {
    if agent_of(&state, &id, &caller.0).is_none() {
        return ApiError::unauthenticated_websocket().into_response();
    }
    let arrival = Arrival::now();
    upgrade.accept(move |sender, reader| async move {
        serve(&state, &id, arrival, sender, reader).await;
    })
}

async fn serve(
    state: &AppState,
    id: &str,
    arrival: Arrival,
    sender: WsSender,
    mut reader: WsReader,
) {
    let hub = &state.hub;
    let worker = WorkerConn::new(TunnelSocket(sender));
    match hub.register_arrived(id, &worker, true, arrival).await {
        Ok(was_hijacked) => {
            log_info(&format!("tunnel_worker_connected worker_id={id}"));
            if was_hijacked {
                hub.notify_hijack_changed(id, false, None);
                hub.broadcast_hijack_state(id).await;
            }
        }
        Err(error) => {
            log_warn(&format!("tunnel_refused worker_id={id} error={error}"));
            let (code, reason) = match &error {
                HubError::Rejected(refusal) if refusal.code == WORKER_REPLACED_CLOSE_CODE => {
                    (refusal.code, refusal.reason.as_str())
                }
                HubError::Rejected(_) => (POLICY, "tunnel refused"),
                _ => (1013, "tunnel refused"),
            };
            reader.close(code, reason).await;
            return;
        }
    }
    hub.touch_activity(id);
    report(state, id).await;
    let connected = make_worker_connected_frame(id, Some(state.clock.wall()));
    let ended = match broadcast(state, id, &connected).await {
        Ok(()) => relay(state, id, &worker, &mut reader).await,
        Err(error) => Err(error),
    };
    let replaced = hub.is_replaced(id, &worker);
    if let Err(error) = ended {
        log_warn(&format!("tunnel_ws_error worker_id={id} error={error}"));
    }
    see_through(hub, retire(state.clone(), id.to_owned(), worker)).await;
    let (code, reason) = if replaced {
        (WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON)
    } else {
        (1000, "")
    };
    reader.close(code, reason).await;
}

async fn broadcast(state: &AppState, id: &str, frame: &(dyn Frame + Sync)) -> Result<(), HubError> {
    match frame.to_payload() {
        Ok(payload) => state.hub.broadcast(id, &payload).await,
        Err(error) => {
            log_warn(&format!("tunnel_frame_failed worker_id={id} error={error}"));
            Ok(())
        }
    }
}

/// Tells the registry whether an agent serves the tunnel.
///
/// One may come while another goes, so whoever writes checks afterwards that it
/// still holds: the last one to write has it right.
async fn report(state: &AppState, id: &str) {
    loop {
        let connected = state.hub.has_worker_socket(id);
        if let Err(error) = state.registry.set_tunnel_connected(id, connected).await {
            log_warn(&format!(
                "tunnel_status_failed worker_id={id} error={error}"
            ));
            return;
        }
        if state.hub.has_worker_socket(id) == connected {
            return;
        }
    }
}

/// Passes on what the agent says until either side ends the connection.
async fn relay(
    state: &AppState,
    id: &str,
    worker: &WorkerConn,
    reader: &mut WsReader,
) -> Result<(), HubError> {
    let mut sweep = interval_at(Instant::now() + LEASE_SWEEP, LEASE_SWEEP);
    sweep.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let terminal = state
        .tunnels
        .get_token(id)
        .is_none_or(|token| token.tunnel_type == "terminal");
    let mut output = Output {
        terminal,
        ..Output::default()
    };
    let ended = loop {
        let message = tokio::select! {
            message = reader.next() => message,
            _ = sweep.tick() => {
                if let Err(error) = state.hub.cleanup_expired_hijack(id).await {
                    log_warn(&format!("tunnel_lease_sweep_failed worker_id={id} error={error}"));
                }
                continue;
            }
        };
        let data = match message {
            None => break Ok(()),
            Some(WsMessage::Binary(data)) => data,
            Some(WsMessage::Text(_)) => {
                log_warn(&format!("tunnel_text_message worker_id={id}"));
                continue;
            }
        };
        if !state.hub.is_active_worker(id, worker) {
            return Ok(());
        }
        let message = TunnelMessage::parse(&data, state.clock.wall());
        if let Err(error) = handle(state, id, worker, message, &mut output).await {
            break Err(error);
        }
    };
    if state.hub.is_active_worker(id, worker) {
        show(state, id, output.end(), None).await?;
    }
    ended
}

/// The output of the data channels as text. A character may be split between
/// two messages of one, so what is unfinished waits for the next.
#[derive(Default)]
struct Output {
    terminal: bool,
    decoders: BTreeMap<u8, Utf8Decoder>,
}

impl Output {
    fn text(&mut self, channel: u8, data: &[u8]) -> String {
        self.decoders.entry(channel).or_default().decode(data)
    }

    /// What is left of a channel that has ended.
    fn end_of(&mut self, channel: u8) -> String {
        let decoder = self.decoders.remove(&channel);
        decoder.map_or_else(String::new, |mut decoder| decoder.finish())
    }

    /// What is left of all of them.
    fn end(&mut self) -> String {
        let left = std::mem::take(&mut self.decoders);
        left.into_values()
            .map(|mut decoder| decoder.finish())
            .collect()
    }
}

/// What the terminal says is the session's output like that of any worker: it is
/// activity, shown to the browsers, and one of the session's events.
async fn show(
    state: &AppState,
    id: &str,
    text: String,
    shared_by: Option<&WorkerConn>,
) -> Result<(), HubError> {
    if text.is_empty()
        || shared_by.is_some_and(|agent| !state.hub.remember_terminal(id, agent, &text))
    {
        return Ok(());
    }
    state.hub.touch_activity(id);
    let frame = make_term_frame(text.as_str(), Some(state.clock.wall()));
    broadcast(state, id, &frame).await?;
    let event = Event::from_iter([("data".to_owned(), text.into())]);
    state.hub.append_event(id, "term", event);
    Ok(())
}

async fn handle(
    state: &AppState,
    id: &str,
    worker: &WorkerConn,
    message: TunnelMessage,
    output: &mut Output,
) -> Result<(), HubError> {
    let hub = &state.hub;
    let terminal = output.terminal;
    let sharing = |channel| (terminal && channel == CHANNEL_DATA).then_some(worker);
    match message {
        TunnelMessage::Open { hijack } => {
            log_info(&format!("tunnel_open worker_id={id}"));
            if let Some(hijack) = hijack {
                let mode = if hijack {
                    InputMode::Hijack
                } else {
                    InputMode::Open
                };
                if hub.set_worker_hello(id, mode, None).await? {
                    hub.broadcast_hijack_state(id).await;
                }
            }
        }
        TunnelMessage::Snapshot(snapshot) => {
            if let Some(committed) = hub.commit_snapshot_event(id, &snapshot, worker) {
                hub.broadcast_snapshot(id, &committed, worker).await?;
            }
        }
        TunnelMessage::Http(message) => {
            hub.touch_activity(id);
            hub.broadcast(id, &message).await?;
            let kind = message.get("type").and_then(|kind| kind.as_str());
            let kind = kind.unwrap_or("http").to_owned();
            hub.append_event(id, &kind, message);
        }
        TunnelMessage::Output { channel, data } => {
            show(state, id, output.text(channel, &data), sharing(channel)).await?;
        }
        TunnelMessage::End(channel) => {
            log_info(&format!("tunnel_eof worker_id={id} channel={channel}"));
            show(state, id, output.end_of(channel), sharing(channel)).await?;
        }
        TunnelMessage::Note(kind) => log_info(&format!("{kind} worker_id={id}")),
        TunnelMessage::Unusable(reason) => log_warn(&format!("{reason} worker_id={id}")),
    }
    Ok(())
}

/// Takes the agent's connection out of the hub and tells who is watching,
/// unless another connection has taken its place.
async fn retire(state: AppState, id: String, worker: WorkerConn) {
    let (state, id) = (&state, id.as_str());
    let hub = &state.hub;
    let removed = hub.deregister_worker(id, &worker).await;
    report(state, id).await;
    let result = match removed {
        Ok(None) => Ok(()),
        Ok(Some(was_hijacked)) => {
            hub.metric("ws_disconnect_total", 1);
            hub.metric("ws_disconnect_worker_total", 1);
            if was_hijacked {
                hub.notify_hijack_changed(id, false, None);
                hub.broadcast_hijack_state(id).await;
            }
            let gone = make_worker_disconnected_frame(id, Some(state.clock.wall()));
            broadcast(state, id, &gone).await
        }
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        log_warn(&format!(
            "tunnel_retire_failed worker_id={id} error={error}"
        ));
    }
    log_info(&format!("tunnel_worker_disconnected worker_id={id}"));
    // Otherwise a tunnel that is gone would count against `max_workers`.
    hub.prune_if_idle(id);
}
