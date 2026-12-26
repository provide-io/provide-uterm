// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Turns the logins `pam_uterm.so` reports into sessions, for as long as the
//! server runs. It does nothing without `pam.notify_socket`.

mod adopt;
mod login;
mod owner;
mod relay;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::task::JoinSet;

use self::adopt::Owners;
use self::login::{start_ticks, Logins, StartTicks};
use self::relay::{wire, Bridge, Relay};
use crate::pty::{PamEvent, PamEventHandler, PamEventKind, PamNotifyListener};
use crate::server::routes::BackgroundLoop;
use crate::server::{log_error, log_info, log_warn, AppState, RegistryError};
use crate::serverconfig::{CaptureOwner, PamConfig, PamMode};

/// What a login runs when nothing is configured.
const SHELL: &str = "/bin/bash";

pub(super) fn integration() -> BackgroundLoop {
    Arc::new(|state, mut stop| {
        Box::pin(async move {
            let pam = &state.config.pam;
            let Some(socket) = pam.notify_socket.clone().filter(|path| !path.is_empty()) else {
                return;
            };
            let listener = match PamNotifyListener::new(&socket, pam.require_peer_uids.clone()) {
                Ok(listener) => listener,
                Err(error) => {
                    log_error(&format!("pam_integration_failed error={error}"));
                    return;
                }
            };
            let owners = Owners::of(rustix::process::geteuid().as_raw());
            let integration = Arc::new(Integration::new(state, start_ticks, owners));
            let handler: PamEventHandler = {
                let integration = Arc::clone(&integration);
                Arc::new(move |event| {
                    let integration = Arc::clone(&integration);
                    Box::pin(async move { integration.handle(event).await })
                })
            };
            if let Err(error) = listener.start(handler).await {
                log_error(&format!("pam_integration_failed error={error}"));
                return;
            }
            log_info(&format!("pam_integration_started socket={socket}"));
            // After the listener, so that no login falls between the two.
            let adopt = integration.adopt();
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => {}
                () = async { adopt.await; std::future::pending().await } => {}
            }
            if let Err(error) = listener.stop().await {
                log_warn(&format!("pam_integration_stop_failed error={error}"));
            }
            integration.end();
            log_info("pam_integration_stopped");
        })
    })
}

struct Integration {
    state: AppState,
    relay: Option<Relay>,
    /// Held while a login's session is made or removed, so that a close never
    /// overtakes its open.
    logins: tokio::sync::Mutex<Logins>,
    bridges: Mutex<HashMap<String, Bridge>>,
    /// The questions to the owner service.
    questions: Mutex<JoinSet<()>>,
    start_ticks: StartTicks,
    owners: Owners,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Integration {
    fn new(state: AppState, start_ticks: StartTicks, owners: Owners) -> Self {
        Self {
            relay: Relay::configured(&state),
            logins: tokio::sync::Mutex::new(Logins::new(start_ticks)),
            bridges: Mutex::default(),
            questions: Mutex::default(),
            state,
            start_ticks,
            owners,
        }
    }

    fn pam(&self) -> &PamConfig {
        &self.state.config.pam
    }

    fn now(&self) -> Duration {
        Duration::try_from_secs_f64(self.state.clock.monotonic()).unwrap_or_default()
    }

    /// Ends the bridges and questions.
    fn end(&self) {
        lock(&self.bridges).clear();
        lock(&self.questions).abort_all();
    }

    async fn handle(&self, event: PamEvent) {
        let opened = event.event == PamEventKind::Open;
        // The names are the sender's words, so they are escaped.
        log_info(&format!(
            "pam_event opened={opened} username={:?} tty={:?} pid={}",
            event.username, event.tty, event.pid
        ));
        if opened {
            self.open(event, false).await;
        } else {
            self.close(&event).await;
        }
    }

    /// Opens the sessions of logins this server missed.
    async fn adopt(&self) {
        if self.pam().mode != PamMode::Capture {
            return;
        }
        let Some(directory) = capture_directory(self.pam()) else {
            return;
        };
        let (start_ticks, owners) = (self.start_ticks, self.owners);
        let scan = move || adopt::scan(&directory, owners, start_ticks);
        for event in tokio::task::spawn_blocking(scan).await.unwrap_or_default() {
            self.open(event, true).await;
        }
    }

    async fn open(&self, event: PamEvent, adopted: bool) {
        let pam = self.pam();
        let terminal = if event.tty.is_empty() {
            "pam"
        } else {
            &event.tty
        };
        let name = format!("{} ({terminal})", event.username);
        let capture = event.capture_socket.as_deref();
        let capture = capture.filter(|path| !path.is_empty() && pam.mode == PamMode::Capture);
        let (id, created) = {
            let mut logins = self.logins.lock().await;
            if adopted {
                let id = login::session_id(&event, self.start_ticks);
                if self.state.registry.definition(&id).await.is_some() {
                    // Restored with its screen and owner, or just opened. Its
                    // close is still to come, when nothing tells the id any more.
                    logins.open(&event, self.now());
                    return;
                }
            }
            let id = logins.open(&event, self.now());
            let session = match capture {
                Some(socket) => capture_session(pam, &event, &id, &name, socket),
                None if pam.auto_session => Some(notify_session(pam, &event, &id, &name)),
                None => None,
            };
            let created = match session {
                Some(session) => self.create(&id, session).await,
                None => false,
            };
            (id, created)
        };
        if created && capture.is_some() && pam.capture_owner == CaptureOwner::Hook {
            let question = owner::resolve(self.state.clone(), event.clone(), id.clone(), adopted);
            let mut questions = lock(&self.questions);
            while questions.try_join_next().is_some() {}
            questions.spawn(question);
        }
        let Some(relay) = &self.relay else {
            return;
        };
        relay.forward(&wire(&event, true)).await;
        if !created {
            return;
        }
        let bridge = Bridge::start(&self.state, relay, &id, &name, capture.is_none()).await;
        match bridge {
            Ok(bridge) => {
                // The login may have closed while the tunnel was made.
                let logins = self.logins.lock().await;
                if logins.is_open(&event, &id) {
                    lock(&self.bridges).insert(id, bridge);
                }
            }
            Err(error) => log_warn(&format!(
                "pam_tunnel_start_failed session_id={id} error={error}"
            )),
        }
    }

    async fn close(&self, event: &PamEvent) {
        let forward = async {
            if let Some(relay) = &self.relay {
                relay.forward(&wire(event, false)).await;
            }
        };
        // Together: neither a session slow to end nor a server slow to answer
        // holds up the other.
        tokio::join!(forward, self.remove(event));
    }

    async fn remove(&self, event: &PamEvent) {
        let mut logins = self.logins.lock().await;
        let id = logins.close(event, self.now());
        lock(&self.bridges).remove(&id);
        match self.state.remove_session(&id).await {
            Ok(()) => log_info(&format!("pam_session_deleted session_id={id:?}")),
            // Its open may never have made one.
            Err(RegistryError::NotFound) => {}
            Err(error) => log_warn(&format!(
                "pam_session_delete_failed session_id={id:?} error={error}"
            )),
        }
    }

    async fn create(&self, id: &str, session: Value) -> bool {
        let session = session.as_object().cloned().unwrap_or_default();
        match self.state.registry.create(session).await {
            Ok(_) => {
                log_info(&format!("pam_session_created session_id={id}"));
                true
            }
            Err(error) => {
                log_warn(&format!(
                    "pam_session_create_failed session_id={id:?} error={error}"
                ));
                false
            }
        }
    }
}

/// A shell of its own for the user who logged in.
fn notify_session(pam: &PamConfig, event: &PamEvent, id: &str, name: &str) -> Value {
    let command = Some(pam.auto_session_command.as_str()).filter(|command| !command.is_empty());
    json!({
        "session_id": id,
        "display_name": name,
        "connector_type": "pty",
        "connector_config": {
            "command": command.unwrap_or(SHELL),
            "username": event.username,
            "inject": false,
        },
        "input_mode": "hijack",
        "auto_start": true,
        // It ends with the login, not when its last viewer leaves.
        "ephemeral": false,
        "tags": ["pam", "notify", event.username],
        "tenant_id": pam.tenant_id,
        "visibility": "operator",
    })
}

/// The login's own terminal, or `None` when its socket is not where sockets
/// may be.
fn capture_session(
    pam: &PamConfig,
    event: &PamEvent,
    id: &str,
    name: &str,
    socket: &str,
) -> Option<Value> {
    if !is_confined(socket, pam) {
        log_warn(&format!("pam_capture_socket_confined socket={socket:?}"));
        return None;
    }
    let mut session = json!({
        "session_id": id,
        "display_name": format!("{name} [live]"),
        "connector_type": "pty_capture",
        "connector_config": {"socket_path": socket},
        // One viewer at a time, once there is any way to type.
        "input_mode": "hijack",
        "auto_start": true,
        "ephemeral": false,
        "tags": ["pam", "capture", event.username],
        "tenant_id": pam.tenant_id,
        "visibility": "operator",
    });
    if pam.capture_owner == CaptureOwner::PamUser {
        if let Some(session) = session.as_object_mut() {
            session.insert("owner".to_owned(), event.username.as_str().into());
        }
    }
    Some(session)
}

/// Where capture sockets are.
fn capture_directory(pam: &PamConfig) -> Option<PathBuf> {
    let configured = pam.capture_socket_dir.as_deref();
    if let Some(directory) = configured.filter(|directory| !directory.is_empty()) {
        return Some(directory.into());
    }
    let notify = Path::new(pam.notify_socket.as_deref()?);
    Some(notify.parent()?.to_owned())
}

/// Whether a capture socket is in the directory for them, links followed.
fn is_confined(socket: &str, pam: &PamConfig) -> bool {
    let Some(directory) = capture_directory(pam) else {
        return false;
    };
    let socket = Path::new(socket);
    let resolved = socket.canonicalize().or_else(|error| {
        // It need not exist yet, unlike its directory. A link to nowhere is
        // not something to bind.
        match (socket.parent(), socket.file_name()) {
            (Some(parent), Some(name)) if socket.symlink_metadata().is_err() => {
                Ok(parent.canonicalize()?.join(name))
            }
            _ => Err(error),
        }
    });
    match (resolved, directory.canonicalize()) {
        (Ok(socket), Ok(directory)) => socket.is_absolute() && socket.starts_with(directory),
        _ => false,
    }
}
