// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Coming back after a reconnect: a token from the last `hello` restores the
//! role and, if nobody took it meanwhile, the lease.

use std::sync::Arc;

use serde_json::Value;

use super::hijack::{control, note};
use super::socket::{Browser, Gone};
use crate::hub::{
    Event, OwnedInputDenied, ResumeSession, ResumeStoreError, ResumeTokenStore, Role,
};
use crate::server::{log_info, log_warn};

/// Why a browser stays what it is. The text is for the log: the peer is not
/// told, as it may be guessing tokens.
#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("token_malformed")]
    Malformed,
    #[error("token_invalid")]
    Invalid,
    #[error("another_holder")]
    AnotherHolder,
    #[error("session_gone")]
    SessionGone,
    #[error("competing_owner")]
    Competing,
    #[error("reclaim_failed")]
    ReclaimFailed,
    #[error(transparent)]
    Store(#[from] ResumeStoreError),
}

/// What became of a lease the browser had when it left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lease {
    /// It has it again, and the worker is paused.
    Reclaimed,
    /// It had none to reclaim, or may go on without.
    None,
}

impl Browser {
    pub(super) async fn resume(&mut self, frame: &Event) -> Result<(), Gone> {
        let Some(store) = self.state.hub.resume_store().cloned() else {
            return Ok(());
        };
        match self.restore(frame, &store).await {
            Ok((token, lease)) => self.welcome_back(&token, lease).await,
            Err(refusal) => {
                log_warn(&format!(
                    "resume_failed worker_id={} reason={refusal}",
                    self.worker_id
                ));
                Ok(())
            }
        }
    }

    /// Looks the token up without using it: whoever it was given to keeps it
    /// when they are turned away. Anybody else who shows it has seen it, so from
    /// then on it is good for nobody.
    async fn session(
        &self,
        token: &str,
        store: &Arc<dyn ResumeTokenStore>,
    ) -> Result<ResumeSession, Refusal> {
        let hub = &self.state.hub;
        // The old connection's clean-up notes whether it held the lease.
        if !hub.wait_resume_token_ready(token, Some(self.conn())).await {
            log_warn(&format!(
                "ws_browser_resume_detach_wait_timeout worker_id={}",
                self.worker_id
            ));
        }
        let session = store.get(token).await?.ok_or(Refusal::Invalid)?;
        if session.holder != self.conn().socket().holder() {
            store.revoke(token).await?;
            return Err(Refusal::AnotherHolder);
        }
        if session.worker_id != self.worker_id {
            return Err(Refusal::Invalid);
        }
        // A session of the same name made since is not the one it had.
        let definition = self.state.registry.definition(&self.worker_id).await;
        let definition = definition.ok_or(Refusal::SessionGone)?;
        // One of the configuration is the same as before a restart, though it
        // was created anew with this server.
        let mut configured = self.state.config.sessions.iter();
        let is_configured = configured.any(|one| {
            one.session_id == definition.session_id && one.created_at == definition.created_at
        });
        #[allow(clippy::cast_precision_loss)] // Microseconds fit until the year 2255.
        let created_at = definition.created_at.as_microsecond() as f64 / 1e6;
        if !is_configured && session.wall_created_at > 0.0 && created_at > session.wall_created_at {
            return Err(Refusal::SessionGone);
        }
        Ok(session)
    }

    async fn restore(
        &mut self,
        frame: &Event,
        store: &Arc<dyn ResumeTokenStore>,
    ) -> Result<(String, Lease), Refusal> {
        let token = frame.get("token").and_then(Value::as_str);
        let token = token
            .filter(|token| !token.is_empty())
            .ok_or(Refusal::Malformed)?;
        let session = self.session(token, store).await?;
        // A token never gives more than the caller's credentials do now.
        let role = session.role.min(self.role);
        let lease = if session.was_hijack_owner && role == Role::Admin {
            self.reclaim().await?
        } else {
            Lease::None
        };
        let new_token = match self.exchange(&session, role, store).await {
            Ok(new_token) => new_token,
            Err(refusal) => {
                if lease == Lease::Reclaimed {
                    self.give_up_reclaimed().await;
                }
                return Err(refusal);
            }
        };
        let hub = &self.state.hub;
        if role != self.role {
            hub.set_browser_role(&self.worker_id, self.conn(), role);
            self.role = role;
        }
        // Retires the token of this connection's own `hello`.
        let bound = hub.replace_browser_resume_token(self.conn(), &new_token);
        if let Err(error) = bound.await {
            log_warn(&format!("resume_token_not_revoked error={error}"));
        }
        Ok((new_token, lease))
    }

    /// Takes the lease back, unless somebody else has it now.
    async fn reclaim(&mut self) -> Result<Lease, Refusal> {
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        if let Err(competing) = hub.try_reclaim_hijack(worker_id, self.conn()).await {
            let excused = hub.is_input_open_mode(worker_id)
                || (competing && self.state.config.allow_stale_owner_role_resume);
            return match (excused, competing) {
                (true, _) => Ok(Lease::None),
                (false, true) => Err(Refusal::Competing),
                (false, false) => Err(Refusal::ReclaimFailed),
            };
        }
        let generation = hub.browser_input_fence(worker_id, self.conn());
        let pause = control("pause", hub.clock().wall());
        let paused = hub.send_browser_owned_input(worker_id, self.conn(), generation, &pause);
        // A tunnel has nobody to pause.
        if !matches!(paused.await, Ok(()) | Err(OwnedInputDenied::Unsupported)) {
            self.give_up_reclaimed().await;
            return Err(Refusal::ReclaimFailed);
        }
        self.owned = true;
        Ok(Lease::Reclaimed)
    }

    /// Undoes a reclaim that led nowhere.
    async fn give_up_reclaimed(&mut self) {
        self.owned = false;
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        match hub.release_ws_hijack(worker_id, self.conn()).await {
            Ok(release) if release.released => hub.broadcast_hijack_state(worker_id).await,
            Ok(_) => {}
            Err(error) => log_warn(&format!(
                "resume_rollback_failed worker_id={worker_id} error={error}"
            )),
        }
    }

    /// Swaps the token for a new one. The new one comes first, so a failing
    /// store cannot cost the browser its token; of several browsers with the
    /// same token one wins.
    async fn exchange(
        &self,
        session: &ResumeSession,
        role: Role,
        store: &Arc<dyn ResumeTokenStore>,
    ) -> Result<String, Refusal> {
        let ttl_s = self.state.hub.config().resume_ttl_s;
        let holder = session.holder.as_deref();
        let new_token = store.create(&self.worker_id, role, ttl_s, holder);
        let new_token = new_token.await?;
        let refusal = match store.consume(&session.token).await {
            Ok(Some(_)) => return Ok(new_token),
            Ok(None) => Refusal::Invalid,
            Err(error) => error.into(),
        };
        // It expires by itself if this fails too.
        let _ = store.revoke(&new_token).await;
        Err(refusal)
    }

    async fn welcome_back(&self, token: &str, lease: Lease) -> Result<(), Gone> {
        let (hub, worker_id) = (&self.state.hub, &self.worker_id);
        let view = hub.register_browser_state_snapshot(worker_id, self.conn());
        let mut hello = self.hello(view, Some(token));
        for flag in ["resumed", "mcp_supported", "vnc_supported"] {
            hello.insert(flag.to_owned(), true.into());
        }
        let told = async {
            self.send_message(&hello).await?;
            self.send_hijack_state().await
        };
        let told = told.await;
        if lease == Lease::Reclaimed {
            hub.broadcast_hijack_state(worker_id).await;
            hub.notify_hijack_changed(worker_id, true, Some("dashboard"));
            note(
                &self.state,
                worker_id,
                "hijack_acquired",
                "dashboard_resume",
            );
        }
        log_info(&format!(
            "ws_browser_resumed worker_id={worker_id} role={} hijack={}",
            self.role.as_str(),
            lease == Lease::Reclaimed
        ));
        told
    }
}
