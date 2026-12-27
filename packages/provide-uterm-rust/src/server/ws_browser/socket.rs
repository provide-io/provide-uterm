// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A browser's connection from the handshake to the clean-up.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde_json::{json, Map, Value};

use crate::bridge::{
    CURRENT_PROTOCOL_VERSION, MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION,
    PREFERRED_PROTOCOL_VERSION,
};
use crate::deckmux::AnonConn;
use crate::frames::{make_error_frame, Frame};
use crate::hub::{
    BrowserConn, BrowserRegistration, BrowserStateSnapshot, Event, HubError, Role, TOO_SLOW,
    TOO_SLOW_REASON,
};
use crate::server::audit::SourceIp;
use crate::server::core::Caller;
use crate::server::state::AppState;
use crate::server::ws_worker::{finish, housekeeping, see_through, Activity, Ending};
use crate::server::{
    encode_message, encode_typed, log_info, log_warn, AdmittedBrowser, ApiError, AuthPrincipal,
    FrameReader, WorkerId, WsReader, WsSender, WsUpgrade,
};

/// How long one message to the browser may take.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// The browser cannot be reached any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Gone;

impl From<Gone> for Ending {
    fn from(_: Gone) -> Self {
        Self::new(1011, "connection stalled")
    }
}

pub(super) async fn term(
    State(state): State<AppState>,
    principal: AuthPrincipal,
    WorkerId(worker_id): WorkerId,
    source: SourceIp,
    upgrade: WsUpgrade,
) -> Response {
    // Before there is a connection: who may not have the terminal gets none.
    let caller = upgrade.caller(&principal);
    let role = match state.role_of_browser(&worker_id, &caller).await {
        Ok(role) => role,
        Err(error) => {
            log_warn(&format!(
                "browser_refused worker_id={worker_id} error={error}"
            ));
            return refused(&error).into_response();
        }
    };
    let opened = Opened {
        state,
        worker_id,
        principal,
        source,
        caller,
        role,
    };
    upgrade.accept(move |sender, reader| serve(opened, sender, reader))
}

/// How somebody is answered who gets no terminal.
fn refused(error: &HubError) -> ApiError {
    if let HubError::Rejected(rejection) = error {
        return ApiError::detail(StatusCode::FORBIDDEN, rejection.reason.as_str());
    }
    // Nobody said that they may not: they may ask again.
    ApiError::detail(
        StatusCode::SERVICE_UNAVAILABLE,
        "browser role resolution failed",
    )
}

/// What is known of a browser when it is let in.
struct Opened {
    state: AppState,
    worker_id: String,
    principal: AuthPrincipal,
    source: SourceIp,
    caller: Caller,
    role: Role,
}

/// An open, registered connection. Dropped without [`Browser::leave`], which
/// only a panic can cause, it leaves all the same.
pub(super) struct Browser {
    pub(super) state: AppState,
    pub(super) worker_id: String,
    pub(super) principal: AuthPrincipal,
    pub(super) source: SourceIp,
    admitted: AdmittedBrowser,
    pub(super) role: Role,
    /// Whether it has held the session since it last gave it back. Whether it
    /// does now, only the hub knows.
    pub(super) owned: bool,
    pub(super) collaboration: Option<crate::hub::Collaboration>,
    pub(super) participant: Option<String>,
    left: bool,
}

impl Drop for Browser {
    fn drop(&mut self) {
        if !self.left && tokio::runtime::Handle::try_current().is_ok() {
            drop(self.leave());
        }
    }
}

async fn serve(opened: Opened, sender: WsSender, mut reader: WsReader) {
    let Opened {
        state,
        worker_id,
        principal,
        source,
        caller,
        role,
    } = opened;
    let right = sender.clone();
    let admitted = state.admit_browser(&worker_id, sender, caller);
    let registering = state
        .hub
        .register_browser(&worker_id, admitted.conn(), role, true);
    let registration = match registering.await {
        Ok(registration) => registration,
        Err(error) => {
            log_warn(&format!(
                "browser_register_failed worker_id={worker_id} error={error}"
            ));
            let Ending { code, reason } = Ending::refused(&error);
            reader.close(code, &reason).await;
            return;
        }
    };
    let collaboration = crate::hub::Collaboration::for_session(
        state.registry.definition(&worker_id).await.as_deref(),
    );
    let mut browser = Browser {
        collaboration,
        participant: None,
        state,
        worker_id,
        principal,
        source,
        admitted,
        role,
        owned: false,
        left: false,
    };
    let state = browser.state.clone();
    let worker_id = browser.worker_id.clone();
    let peer = Activity::new(Arc::clone(state.hub.clock()));
    let run = async {
        match browser.greet(registration).await {
            Ok(()) => browser.read(&mut reader, &peer).await,
            Err(gone) => Some(gone.into()),
        }
    };
    let ending = tokio::select! {
        biased;
        _ = right.has_ended() => None,
        ending = run => ending,
        () = housekeeping(&state, &worker_id, &peer) => Some(Ending::new(1000, "")),
    };
    let leave = browser.leave();
    let outbox = browser.admitted.outbox();
    let ending = if let Some((code, reason)) = right.how_it_ended() {
        Some(Ending::new(code, reason))
    } else if outbox.too_slow() {
        Some(Ending::new(TOO_SLOW, TOO_SLOW_REASON))
    } else {
        ending
    };
    let close = async {
        if ending.is_some() {
            outbox.last_words().await;
        }
        finish(reader, ending, std::future::ready(())).await;
    };
    tokio::join!(leave, close);
}

impl Browser {
    pub(super) fn conn(&self) -> &BrowserConn {
        self.admitted.conn()
    }

    /// Its presence identity when it has no name.
    pub(super) fn anonymous(&self) -> &AnonConn {
        self.admitted.anonymous()
    }

    /// Sends encoded text.
    async fn send(&self, payload: &str) -> Result<(), Gone> {
        let sent =
            tokio::time::timeout(SEND_TIMEOUT, self.conn().socket().send_text(payload)).await;
        match sent {
            Ok(Ok(())) => Ok(()),
            _ => Err(Gone),
        }
    }

    pub(super) async fn send_message(&self, message: &Event) -> Result<(), Gone> {
        self.send(&encode_message(message)).await
    }

    pub(super) async fn send_frame(&self, frame: &(dyn Frame + Sync)) -> Result<(), Gone> {
        match encode_typed(frame) {
            Ok(payload) => self.send(&payload).await,
            Err(error) => {
                log_warn(&format!("browser_frame_not_encoded error={error}"));
                Ok(())
            }
        }
    }

    pub(super) async fn tell(&self, error: &str) -> Result<(), Gone> {
        self.send_frame(&make_error_frame(error)).await
    }

    pub(super) async fn send_hijack_state(&self) -> Result<(), Gone> {
        let hub = &self.state.hub;
        let frame = hub.hijack_state_msg_for(&self.worker_id, self.conn());
        self.send_frame(&frame).await
    }

    /// The fields every `hello` has. `token` is what to resume with.
    pub(super) fn hello(
        &self,
        view: BrowserStateSnapshot,
        token: Option<&str>,
    ) -> Map<String, Value> {
        let hello = json!({
            "type": "hello",
            "worker_id": self.worker_id,
            "can_hijack": self.role == Role::Admin,
            "hijacked": view.is_hijacked,
            "hijacked_by_me": view.hijacked_by_me,
            "worker_online": view.worker_online,
            "input_mode": view.input_mode.as_str(),
            "role": self.role.as_str(),
            "hijack_control": "ws",
            "hijack_step_supported": true,
            "capabilities": {"hijack_control": "ws", "hijack_step_supported": true},
            "resume_supported": self.state.hub.resume_store().is_some(),
            "resume_token": token,
        });
        hello.as_object().cloned().unwrap_or_default()
    }

    /// Tells the browser where it is, then lets broadcasts through.
    async fn greet(&mut self, registration: BrowserRegistration) -> Result<(), Gone> {
        let hub = self.state.hub.clone();
        hub.touch_activity(&self.worker_id);
        log_info(&format!(
            "ws_browser_connected worker_id={} role={}",
            self.worker_id,
            self.role.as_str()
        ));
        let token = registration.resume_token.as_deref();
        let mut hello = self.hello(registration.state, token);
        let protocol = json!({
            "selected": PREFERRED_PROTOCOL_VERSION,
            "server_min": MIN_PROTOCOL_VERSION,
            "server_max": MAX_PROTOCOL_VERSION,
        });
        hello.extend([
            (
                "protocol_version".to_owned(),
                CURRENT_PROTOCOL_VERSION.into(),
            ),
            ("protocol".to_owned(), protocol),
        ]);
        if self.is_present() {
            hello.insert("presence_enabled".to_owned(), true.into());
        }
        hello.extend([
            ("mcp_supported".to_owned(), true.into()),
            ("vnc_supported".to_owned(), true.into()),
        ]);
        self.send_message(&hello).await?;
        self.send_hijack_state().await?;
        if let Some(roster) = self.join_presence() {
            self.participant = roster
                .get("your_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(user) = &self.participant {
                hub.join_turns(&self.worker_id, self.conn(), user);
            }
            self.send_message(&roster).await?;
        }
        if let Some(snapshot) = registration.initial_snapshot {
            self.send_message(&snapshot).await?;
        }
        hub.request_screen_for(&self.worker_id, self.conn()).await;
        hub.activate_browser_broadcasts(&self.worker_id, self.conn())
            .await;
        hub.show_pending_approvals(&self.worker_id, self.conn(), self.role)
            .await;
        Ok(())
    }

    /// Reads until the connection is over; `None` when it already is.
    async fn read(&mut self, reader: &mut WsReader, peer: &Activity) -> Option<Ending> {
        let mut frames = FrameReader::new(self.state.hub.max_ws_message_bytes());
        let mut limits = match super::dispatch::Limits::new(&self.state.hub) {
            Ok(limits) => limits,
            Err(error) => {
                log_warn(&format!("browser_limits_invalid error={error}"));
                return Some(Ending::new(1011, "registration failed"));
            }
        };
        while let Some(received) = reader.next().await {
            peer.touch();
            let chunks = match frames.read(&received.into_channel_text()) {
                Ok(chunks) => chunks,
                Err(error) => {
                    log_warn(&format!(
                        "ws_browser_bad_stream worker_id={} error={error}",
                        self.worker_id
                    ));
                    return Some(Ending::new(1003, error.to_string()));
                }
            };
            for chunk in chunks {
                if let Err(gone) = self.dispatch(chunk, &mut limits).await {
                    return Some(gone.into());
                }
            }
            peer.touch();
        }
        None
    }

    /// Has the browser give back what it held, and tells the others of the
    /// session. The future waits for that, for a while.
    fn leave(&mut self) -> impl Future<Output = ()> + Send + 'static {
        self.left = true;
        let hub = &self.state.hub;
        hub.metric("ws_disconnect_total", 1);
        hub.metric("ws_disconnect_browser_total", 1);
        hub.touch_activity(&self.worker_id);
        let leaving = Leaving {
            state: self.state.clone(),
            worker_id: self.worker_id.clone(),
            conn: self.conn().clone(),
            anonymous: Arc::clone(self.admitted.anonymous()),
            owned: self.owned,
        };
        see_through(hub, leaving.leave())
    }
}

/// A browser whose connection has ended.
struct Leaving {
    state: AppState,
    worker_id: String,
    conn: BrowserConn,
    anonymous: Arc<AnonConn>,
    owned: bool,
}

impl Leaving {
    /// Gives back what the browser held, and then tells the others. In this
    /// order: one of them may take nothing, and the worker is not to stay
    /// paused meanwhile.
    async fn leave(self) {
        let (hub, worker_id) = (&self.state.hub, self.worker_id.as_str());
        let left = hub.cleanup_browser_disconnect(worker_id, &self.conn, self.owned);
        let was_owner = match left.await {
            Ok(left) => left.was_owner,
            Err(error) => {
                log_warn(&format!(
                    "browser_cleanup_failed worker_id={worker_id} error={error}"
                ));
                false
            }
        };
        if was_owner {
            let owner = "dashboard_ws_disconnect";
            super::hijack::note(&self.state, worker_id, "hijack_released", owner);
        }
        let deckmux = &self.state.deckmux;
        if let Err(error) = deckmux.on_browser_disconnect(worker_id, &*self.anonymous) {
            log_warn(&format!(
                "presence_failed worker_id={worker_id} error={error}"
            ));
        }
        if was_owner {
            hub.broadcast_hijack_state(worker_id).await;
        }
        hub.prune_if_idle(worker_id);
    }
}
