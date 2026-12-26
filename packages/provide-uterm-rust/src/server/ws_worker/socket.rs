// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `GET /ws/worker/{worker_id}/term`: a worker's output comes in, input and
//! control go out.

use std::future::Future;
use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Value};

use super::departure::see_through;
use super::frames::{build, WorkerFrame};
use super::keepalive::{finish, housekeeping, Activity, Ending};
use crate::bridge::{
    negotiate_from_hello, ProtocolMismatchError, MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION,
    WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON,
};
use crate::controlchannel::Chunk;
use crate::frames::{
    make_term_frame, make_worker_connected_frame, make_worker_disconnected_frame, Frame,
};
use crate::hub::{parse_input_mode, Arrival, Event, TermHub, WorkerConn, WorkerFrameOnInvalid};
use crate::server::state::AppState;
use crate::server::{
    encode_message, log_info, log_warn, worker_conn, FrameReader, WorkerId, WsReader, WsSender,
    WsUpgrade,
};
use crate::serverauth::{extract_bearer_token, AuthRequest};

pub(super) async fn term(
    State(state): State<AppState>,
    WorkerId(worker_id): WorkerId,
    headers: HeaderMap,
    upgrade: WsUpgrade,
) -> Response {
    // An authenticated user is not a worker.
    let request = AuthRequest::from_headers(&headers, None);
    let token = extract_bearer_token(&request).unwrap_or_default();
    let allowed = state.hub.admits_worker(token);
    let arrival = Arrival::now();
    upgrade.accept(move |sender, reader| async move {
        if allowed {
            serve(&state, worker_id, arrival, sender, reader).await;
        } else {
            // Said on the open socket: a refused handshake shows no reason.
            state.metrics.inc("auth_failures_ws_total", 1);
            reader.close(1008, "authentication required").await;
        }
    })
}

/// Tells browsers something. An undecidable output policy costs them the
/// frame; the worker is not to blame.
async fn broadcast(hub: &TermHub, worker_id: &str, message: &Event) {
    if let Err(error) = hub.broadcast(worker_id, message).await {
        log_warn(&format!(
            "worker_frame_not_broadcast worker_id={worker_id} error={error}"
        ));
    }
}

/// A frame of ours as a hub message. They all serialise to objects.
fn message(frame: &dyn Frame) -> Event {
    frame.to_payload().unwrap_or_default()
}

/// A registered worker. Dropped without [`Registered::leave`], which only a
/// panic can cause, it leaves all the same.
pub(super) struct Registered {
    pub(super) hub: TermHub,
    pub(super) worker_id: String,
    pub(super) conn: WorkerConn,
    pub(super) left: bool,
}

impl Registered {
    /// Takes the worker off the hub, and has the browsers told. The future
    /// waits for that, for a while.
    fn leave(&mut self) -> impl Future<Output = ()> + Send + 'static {
        self.left = true;
        let leave = leave(self.hub.clone(), self.worker_id.clone(), self.conn.clone());
        see_through(&self.hub, leave)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        if !self.left && tokio::runtime::Handle::try_current().is_ok() {
            drop(self.leave());
        }
    }
}

async fn leave(hub: TermHub, worker_id: String, conn: WorkerConn) {
    let worker_id = worker_id.as_str();
    match hub.deregister_worker(worker_id, &conn).await {
        Ok(Some(was_hijacked)) => {
            hub.metric("ws_disconnect_total", 1);
            hub.metric("ws_disconnect_worker_total", 1);
            log_info(&format!("term_worker_disconnected worker_id={worker_id}"));
            let gone = make_worker_disconnected_frame(worker_id, Some(hub.clock().wall()));
            if was_hijacked {
                hub.notify_hijack_changed(worker_id, false, None);
            }
            broadcast(&hub, worker_id, &message(&gone)).await;
            if was_hijacked {
                hub.broadcast_hijack_state(worker_id).await;
            }
        }
        // Another connection serves the worker now.
        Ok(None) => {}
        Err(error) => log_warn(&format!(
            "worker_deregister_failed worker_id={worker_id} error={error}"
        )),
    }
    hub.prune_if_idle(worker_id);
}

async fn serve(
    state: &AppState,
    worker_id: String,
    arrival: Arrival,
    sender: WsSender,
    mut reader: WsReader,
) {
    let hub = &state.hub;
    let conn = worker_conn(sender.clone());
    let registered = hub.register_arrived(&worker_id, &conn, false, arrival);
    let was_hijacked = match registered.await {
        Ok(was_hijacked) => was_hijacked,
        Err(error) => {
            log_warn(&format!(
                "worker_register_failed worker_id={worker_id} error={error}"
            ));
            let Ending { code, reason } = Ending::refused(&error);
            reader.close(code, &reason).await;
            return;
        }
    };
    let mut registered = Registered {
        hub: hub.clone(),
        worker_id: worker_id.clone(),
        conn: conn.clone(),
        left: false,
    };
    let peer = Activity::new(Arc::clone(hub.clock()));
    let connection = Connection {
        state,
        worker_id: &worker_id,
        conn: &conn,
        sender: &sender,
    };
    let run = async {
        connection.announce(was_hijacked).await;
        connection.read(&mut reader, &peer).await
    };
    let ending = tokio::select! {
        ending = run => ending,
        () = housekeeping(state, &worker_id, &peer) => Some(Ending::new(1000, "")),
    };
    finish(reader, ending, registered.leave()).await;
}

struct Connection<'a> {
    state: &'a AppState,
    worker_id: &'a str,
    conn: &'a WorkerConn,
    sender: &'a WsSender,
}

impl Connection<'_> {
    async fn announce(&self, was_hijacked: bool) {
        let (hub, worker_id) = (&self.state.hub, self.worker_id);
        hub.touch_activity(worker_id);
        log_info(&format!("term_worker_connected worker_id={worker_id}"));
        if was_hijacked {
            hub.notify_hijack_changed(worker_id, false, None);
            hub.broadcast_hijack_state(worker_id).await;
        }
        let connected = make_worker_connected_frame(worker_id, Some(hub.clock().wall()));
        broadcast(hub, worker_id, &message(&connected)).await;
        hub.request_snapshot(worker_id).await;
    }

    /// Reads until the connection is over; `None` when it already is.
    async fn read(&self, reader: &mut WsReader, peer: &Activity) -> Option<Ending> {
        let hub = &self.state.hub;
        let mut frames = FrameReader::new(hub.max_ws_message_bytes());
        while let Some(received) = reader.next().await {
            peer.touch();
            if !hub.is_active_worker(self.worker_id, self.conn) {
                return Some(if hub.is_replaced(self.worker_id, self.conn) {
                    Ending::new(WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON)
                } else {
                    Ending::new(1000, "")
                });
            }
            let chunks = match frames.read(&received.into_channel_text()) {
                Ok(chunks) => chunks,
                Err(error) => {
                    log_warn(&format!(
                        "ws_worker_bad_stream worker_id={} error={error}",
                        self.worker_id
                    ));
                    return Some(Ending::new(1003, error.to_string()));
                }
            };
            for chunk in chunks {
                let ending = match chunk {
                    Chunk::Data(data) => {
                        self.output(data).await;
                        None
                    }
                    Chunk::Control(control) => self.control(control, false).await,
                    Chunk::Garbled(control) => self.control(control, true).await,
                };
                if ending.is_some() {
                    return ending;
                }
            }
            peer.touch();
        }
        None
    }

    async fn output(&self, data: String) {
        if data.is_empty() {
            return;
        }
        let hub = &self.state.hub;
        hub.touch_activity(self.worker_id);
        let frame = make_term_frame(data.as_str(), Some(hub.clock().wall()));
        broadcast(hub, self.worker_id, &message(&frame)).await;
        // The event is what fan-out collects a session's answer from.
        let event = Event::from_iter([("data".to_owned(), Value::from(data))]);
        hub.append_event(self.worker_id, "term", event);
    }

    async fn control(&self, control: Event, garbled: bool) -> Option<Ending> {
        let hub = &self.state.hub;
        if control.get("type").and_then(Value::as_str) == Some("worker_hello") {
            return self.hello(&control).await;
        }
        match build(control, hub.clock().wall(), garbled) {
            Ok(Some(frame)) => {
                self.pass_on(frame).await;
                None
            }
            Ok(None) => None,
            Err(error) => {
                hub.metric("ws_worker_frame_invalid_total", 1);
                log_warn(&format!(
                    "ws_worker_frame_invalid worker_id={} error={error}",
                    self.worker_id
                ));
                if hub.worker_frame_on_invalid() == WorkerFrameOnInvalid::Drop {
                    return None;
                }
                self.tell(&json!({"type": "error", "reason": "invalid_frame"}))
                    .await;
                Some(Ending::new(1003, "invalid_frame"))
            }
        }
    }

    async fn pass_on(&self, frame: WorkerFrame) {
        let (hub, worker_id) = (&self.state.hub, self.worker_id);
        match frame {
            WorkerFrame::Snapshot(snapshot) => {
                // `None`: another connection serves the worker now.
                let Some(committed) = hub.commit_snapshot_event(worker_id, &snapshot, self.conn)
                else {
                    return;
                };
                let sent = hub.broadcast_snapshot(worker_id, &committed, self.conn);
                if let Err(error) = sent.await {
                    log_warn(&format!(
                        "snapshot_not_broadcast worker_id={worker_id} error={error}"
                    ));
                }
            }
            WorkerFrame::Analysis(analysis) => broadcast(hub, worker_id, &analysis).await,
            WorkerFrame::Status(status) => {
                broadcast(hub, worker_id, &status).await;
                let event = Event::from_iter([("status".to_owned(), Value::Object(status))]);
                hub.append_event(worker_id, "worker_status", event);
            }
        }
    }

    async fn hello(&self, hello: &Event) -> Option<Ending> {
        let (hub, worker_id) = (&self.state.hub, self.worker_id);
        let selected = match negotiate_from_hello(hello) {
            Ok(selected) => selected,
            Err(ProtocolMismatchError {
                client_min,
                client_max,
            }) => {
                log_warn(&format!(
                    "worker_hello_protocol_mismatch worker_id={worker_id} \
                     client=[{client_min},{client_max}]"
                ));
                self.tell(&json!({
                    "type": "error",
                    "reason": "protocol_mismatch",
                    "client_min": client_min,
                    "client_max": client_max,
                    "server_min": MIN_PROTOCOL_VERSION,
                    "server_max": MAX_PROTOCOL_VERSION,
                }))
                .await;
                return Some(Ending::new(1002, "protocol_mismatch"));
            }
        };
        let announced = hello.get("input_mode").filter(|mode| !mode.is_null())?;
        let mode = announced
            .as_str()
            .and_then(|mode| parse_input_mode(mode).ok());
        let Some(mode) = mode else {
            log_warn(&format!("worker_hello_invalid_mode worker_id={worker_id}"));
            return None;
        };
        match hub.set_worker_hello(worker_id, mode, Some(selected)).await {
            Ok(true) => hub.broadcast_hijack_state(worker_id).await,
            Ok(false) => {}
            Err(error) => log_warn(&format!(
                "worker_hello_failed worker_id={worker_id} error={error}"
            )),
        }
        None
    }

    /// Tells the worker why its connection is about to end.
    async fn tell(&self, frame: &Value) {
        if let Value::Object(frame) = frame {
            // It may be gone already; the close comes next either way.
            let _ = self.sender.send_text(&encode_message(frame)).await;
        }
    }
}
