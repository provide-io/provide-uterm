// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is left of the right that something was opened with.
//!
//! Somebody came with who they are, perhaps with a tunnel's link, perhaps with
//! an API key. Each may be taken back by itself, and whoever has enough left
//! stays. Nobody is asked about what is known here: a link that was revoked is
//! gone whatever a policy engine says of its session.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Semaphore;

use super::super::core::BrowserRoles;
use super::super::registry::SessionRegistry;
use super::{Cause, Door, End, Judge, NoAnswer, Visit, Who};
use crate::hub::SharedClock;
use crate::serverauth::{heard, ApiKeyStore, AuthorizationService, Capability, Principal};
use crate::serverconfig::SessionDefinition;
use crate::tunnel::{verify_token, Store};

/// How many are judged at once: a policy engine is asked about each.
const AT_ONCE: usize = 32;
const SUBJECT_OF_KEY: &str = "apikey:";
const NEVER: f64 = f64::INFINITY;
const LONG_AGO: f64 = f64::NEG_INFINITY;

/// How much somebody may of what they have open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum May {
    All,
    Less,
    Nothing,
}

impl May {
    fn all_if(allowed: bool) -> Self {
        if allowed {
            Self::All
        } else {
            Self::Nothing
        }
    }
}

/// What became of what somebody came with.
struct Left {
    principal: Option<Principal>,
    link_gone: bool,
    key_gone: bool,
}

/// Judges by what a server knows.
pub(in crate::server) struct SessionJudge {
    pub(super) roles: Arc<BrowserRoles>,
    pub(super) authz: Arc<AuthorizationService>,
    pub(super) registry: Arc<dyn SessionRegistry>,
    pub(super) tunnels: Arc<dyn Store>,
    pub(super) api_keys: Option<Arc<ApiKeyStore>>,
    pub(super) clock: SharedClock,
    room: Semaphore,
}

impl SessionJudge {
    pub(in crate::server) fn new(
        roles: Arc<BrowserRoles>,
        authz: Arc<AuthorizationService>,
        registry: Arc<dyn SessionRegistry>,
        tunnels: Arc<dyn Store>,
        api_keys: Option<Arc<ApiKeyStore>>,
        clock: SharedClock,
    ) -> Self {
        Self {
            roles,
            authz,
            registry,
            tunnels,
            api_keys,
            clock,
            room: Semaphore::new(AT_ONCE),
        }
    }

    fn sign_in_expiry(who: &Who) -> f64 {
        let principal = who.principal.as_ref();
        principal
            .and_then(|principal| principal.signed_in_until)
            .unwrap_or(NEVER)
    }

    /// When the link ends that somebody came with: never without one, long ago
    /// if it was taken back.
    fn link_expiry(&self, session_id: &str, who: &Who) -> f64 {
        let link = who.principal.as_ref().and_then(|one| one.link.as_ref());
        let Some(link) = link else {
            return NEVER;
        };
        let presented = who.link_token.as_deref().unwrap_or_default();
        let Some(record) = self.tunnels.get_token(session_id) else {
            return LONG_AGO;
        };
        let digest = if link.tunnel_share {
            &record.share_token_hash
        } else {
            &record.control_token_hash
        };
        if verify_token(presented, digest) {
            record.expires_at
        } else {
            LONG_AGO
        }
    }

    fn key_expiry(&self, who: &Who) -> f64 {
        let subject = who.principal.as_ref().map(|one| one.subject_id.as_str());
        let id = subject.and_then(|subject| subject.strip_prefix(SUBJECT_OF_KEY));
        // A key is never forgotten: one that is not known is a name that an
        // identity provider gave somebody.
        let key = id.and_then(|id| self.api_keys.as_ref()?.find(id));
        key.map_or(NEVER, |key| {
            if key.revoked {
                LONG_AGO
            } else {
                key.expires_at.unwrap_or(NEVER)
            }
        })
    }

    fn left(&self, session_id: &str, who: &Who) -> Left {
        let now = self.clock.wall();
        let link_gone = self.link_expiry(session_id, who) <= now;
        let key_gone = self.key_expiry(who) <= now;
        let principal = who.principal.as_deref().and_then(|principal| {
            let link = principal.link.clone().filter(|_| !link_gone);
            if key_gone {
                // They hold the link still, and as at the door that is all: they
                // did not sign in, and have no role of their own.
                return link.map(|link| Principal::with_link(None, Arc::unwrap_or_clone(link)));
            }
            if link_gone && principal.is_only_a_link() {
                return None;
            }
            let mut left = principal.clone();
            left.link = link;
            Some(left)
        });
        Left {
            principal,
            link_gone,
            key_gone,
        }
    }

    async fn ask(
        &self,
        visit: &Visit,
        who: &Who,
        principal: &Principal,
        less: bool,
        ended: End,
    ) -> Result<Option<End>, NoAnswer> {
        let session = self.registry.definition(&visit.session_id).await;
        let session = session.as_deref();
        let is_adhoc = who.admission.is_some_and(|admission| admission.adhoc);
        if session.is_none() && !is_adhoc {
            // It was deleted. Nothing more comes of it, and one that is made
            // with its id ends what is still open.
            return Ok(less.then_some(ended));
        }
        let (may, answered) = heard(self.may(visit.door, who, principal, session)).await;
        if may != May::All && !answered {
            // Where something is gone for certain and nobody says that the rest
            // is enough, whoever has a right of their own comes back once there
            // is an answer.
            return if less {
                Ok(Some(End::new(Cause::Unanswered)))
            } else {
                Err(NoAnswer)
            };
        }
        Ok(match may {
            May::All => None,
            // Whoever comes back gets that, also when it was a link that gave
            // more.
            May::Less => Some(End::new(Cause::Changed)),
            May::Nothing => match session {
                // What a request is answered now is what the next one will be.
                Some(session) if !self.authz.can_know_of(principal, session).await => {
                    let detail = format!("unknown session: {}", session.session_id);
                    Some(End::with(ended.cause, 404, detail))
                }
                _ => Some(ended),
            },
        })
    }

    /// How much of what is open `principal` may have.
    async fn may(
        &self,
        door: Door,
        who: &Who,
        principal: &Principal,
        session: Option<&SessionDefinition>,
    ) -> May {
        let authz = &self.authz;
        if door == Door::Terminal {
            let Some(now) = self.roles.role_for(principal, session).await else {
                return May::Nothing;
            };
            let lower = who.admission.is_some_and(|was| now.role < was.role);
            return if lower || (now.only_watches && who.was_among_them()) {
                May::Less
            } else {
                May::All
            };
        }
        // Only a terminal is opened of a session that has no definition.
        let Some(session) = session else {
            return May::Nothing;
        };
        if door == Door::Reader {
            if !authz.can_read_session(principal, session).await {
                return May::Nothing;
            }
            return if who.was_among_them() && !authz.reaches(principal, session).await {
                May::Less
            } else {
                May::All
            };
        }
        if door == Door::Console {
            let attach = authz.has_capability(principal, Capability::GraphicalAttach);
            if !attach.await {
                return May::Nothing;
            }
        }
        let drives = authz.can_drive_session(principal, session, Capability::SessionHijack);
        May::all_if(drives.await)
    }
}

#[async_trait]
impl Judge for SessionJudge {
    fn let_in(&self, visit: &Visit) -> bool {
        let who = visit.who();
        who.principal.is_some()
            && match visit.door {
                Door::Terminal => who.admission.is_some(),
                Door::Agent => who.agent_token.is_some(),
                Door::Console | Door::Reader | Door::Lease => true,
            }
    }

    fn lost(&self, visit: &Visit) -> bool {
        let (session_id, who) = (&visit.session_id, visit.who());
        if visit.door == Door::Agent {
            let presented = who.agent_token.as_deref().unwrap_or_default();
            let record = self.tunnels.get_token(session_id);
            return !record
                .is_some_and(|record| verify_token(presented, &record.worker_token_hash));
        }
        let left = self.left(session_id, &who);
        left.link_gone || left.key_gone || Self::sign_in_expiry(&who) <= self.clock.wall()
    }

    fn cut_off(&self, visit: &Visit) -> bool {
        let principal = visit.who().principal;
        visit.door != Door::Agent
            && principal.is_some_and(|principal| {
                self.authz
                    .share_viewer_revoked(&principal, &visit.session_id)
            })
    }

    /// What has expired already is not counted: it was judged by.
    fn good_for_s(&self, visit: &Visit, checked_at: f64) -> f64 {
        if visit.door == Door::Agent {
            return NEVER;
        }
        let who = visit.who();
        let ends = [
            self.link_expiry(&visit.session_id, &who),
            self.key_expiry(&who),
            Self::sign_in_expiry(&who),
        ];
        // Only deadlines already past at the start were covered by this check.
        let now = self.clock.wall();
        ends.into_iter()
            .filter(|end| *end > checked_at)
            .map(|end| (end - now).max(0.0))
            .fold(NEVER, f64::min)
    }

    async fn judge(&self, visit: &Visit) -> Result<Option<End>, NoAnswer> {
        if visit.door == Door::Agent {
            return Ok(self.lost(visit).then(|| End::new(Cause::Tunnel)));
        }
        let who = visit.who();
        let left = self.left(&visit.session_id, &who);
        if self.cut_off(visit) {
            return Ok(Some(End::new(Cause::Link)));
        }
        if Self::sign_in_expiry(&who) <= self.clock.wall() {
            return Ok(Some(End::new(Cause::SignedOut)));
        }
        let cause = if left.link_gone {
            Cause::Link
        } else {
            Cause::Changed
        };
        let Some(principal) = left.principal else {
            return Ok(Some(End::with(cause, 401, "authentication required")));
        };
        // The semaphore is never closed.
        let _room = self.room.acquire().await;
        let less = left.link_gone || left.key_gone;
        self.ask(visit, &who, &principal, less, End::new(cause))
            .await
    }
}
