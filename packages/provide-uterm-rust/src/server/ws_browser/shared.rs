// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What browsers do together: presence, and commands to groups of sessions.

use serde_json::{Map, Value};

use super::socket::{Browser, Gone};
use crate::deckmux::{self, DeckMuxError, Message};
use crate::hub::Event;
use crate::server::audit::record_fanout;
use crate::server::log_warn;
use crate::serverauth::ANONYMOUS;

impl Browser {
    /// Whom presence shows. In test mode everyone is the same admin, so
    /// connections are told apart instead.
    fn present_as(&self) -> Option<&dyn deckmux::Principal> {
        let principal: &dyn deckmux::Principal = self.principal.0.as_ref();
        (!self.state.test_mode).then_some(principal)
    }

    fn check(&self, outcome: Result<(), DeckMuxError>) {
        if let Err(error) = outcome {
            log_warn(&format!(
                "presence_failed worker_id={} error={error}",
                self.worker_id
            ));
        }
    }

    /// Whether it is there with the others of the session, and not for watching
    /// it from another tenant only.
    pub(super) fn is_present(&self) -> bool {
        self.collaboration.is_some() && !self.conn().socket().only_watches()
    }

    /// Joins the others, returning who is there.
    pub(super) fn join_presence(&self) -> Option<Message> {
        if !self.is_present() {
            return None;
        }
        let settings = self.collaboration.as_ref()?;
        let mut config = Event::from_iter([
            (
                "auto_transfer_idle_s".to_owned(),
                settings.auto_transfer_idle_s.into(),
            ),
            (
                "keystroke_queue".to_owned(),
                settings.keystroke_queue.as_str().into(),
            ),
            (
                "keystroke_replay_confirm".to_owned(),
                settings.keystroke_replay_confirm.into(),
            ),
        ]);
        if settings.keystroke_replay_confirm.is_none() {
            config.shift_remove("keystroke_replay_confirm");
        }
        let roster = self.state.deckmux.connect_with_config(
            &self.worker_id,
            self.anonymous(),
            self.role.as_str(),
            self.present_as(),
            config,
        );
        match roster {
            Ok(roster) => Some(roster),
            Err(error) => {
                self.check(Err(error));
                None
            }
        }
    }

    pub(super) async fn presence(&self, frame: &Event) {
        if !self.is_present() {
            return;
        }
        let deckmux = &self.state.deckmux;
        if frame["type"] != "presence_update" {
            if let (Some(settings), Some(user)) = (&self.collaboration, &self.participant) {
                let store = deckmux.get_presence_store(&self.worker_id);
                self.state
                    .hub
                    .collaborate(&self.worker_id, self.conn(), user, *settings, store, frame)
                    .await;
            }
            return;
        }
        if frame.get("typing") == Some(&Value::Bool(true)) {
            self.state.hub.turn_activity(&self.worker_id, self.conn());
        }
        let anonymous = self.anonymous();
        self.check(deckmux.handle_message(&self.worker_id, anonymous, frame, self.present_as()));
    }

    /// Sends a command to every session of a group. Only for admins of the
    /// whole server, whatever their role here.
    pub(super) async fn fan_out(&self, frame: &Event) -> Result<(), Gone> {
        let state = &self.state;
        let principal = &self.principal;
        // The pass of a gateway is good for the session it names, not for a group.
        let is_nobody = principal.subject_id == ANONYMOUS || principal.gateway.is_some();
        if is_nobody || !state.authz.is_admin(principal).await {
            return self.tell("global admin role required").await;
        }
        let mut texts = [("group_id", ""), ("data", "")];
        for (key, text) in &mut texts {
            let Some(value) = frame.get(*key) else {
                continue;
            };
            let Some(value) = value.as_str() else {
                return self.tell(&format!("{key} must be a string")).await;
            };
            *text = value;
        }
        let [(_, group_id), (_, command)] = texts;
        // Nothing is said about a group that is not the caller's.
        if state
            .fanout
            .get_group(group_id, &principal.person())
            .is_none()
        {
            return Ok(());
        }
        let sending = state.fanout.send(group_id, command, principal, None, None);
        let result = tokio::select! {
            result = sending => Some(result),
            () = state.stopping() => None,
        };
        let send_id = result.as_ref().map(|result| result.send_id.as_str());
        let source = &self.source;
        record_fanout(state, principal, source, group_id, send_id, command).await;
        let Some(result) = result else {
            // The reader ends the connection.
            return Ok(());
        };
        let mut answer = Map::from_iter([("type".to_owned(), Value::from("fanout_result"))]);
        answer.extend(result.to_payload());
        self.send_message(&answer).await
    }
}
