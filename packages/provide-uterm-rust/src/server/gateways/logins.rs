// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Letting a person in who comes through an SSH gateway, and out again (Python
//! `server/gateway_login.py`).
//!
//! The gateway's pass says which key was used; who that is, and what they may
//! do, is looked up here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::Request;
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use super::keys::{role_of, KeyRefusal, SshKeys};
use crate::controlplane::{ControlPlaneError, Engine, SshKeyRecord};
use crate::hub::{SharedClock, TokenBucket};
use crate::server::audit::{Audit, SourceIp};
use crate::server::auth::is_websocket;
use crate::server::error::ApiError;
use crate::server::state::AppState;
use crate::serverauth::gateway_pass::{
    carries_pass, pass_audience, Door, GatewayKey, GatewayPass, PassRefusal, PassRefused,
    PassRequest, PassRules, PassVerifier,
};
use crate::serverauth::{Principal, Role, API_KEY_HEADER};
use crate::serverconfig::UtermServerConfig;

/// How many times a second each gateway may ask.
const LOOKUPS_PER_S: f64 = 100.0;
/// Said to a gateway whose pass may have been used before the start. The next one
/// is good.
const JUST_STARTED: &str = "the server has just started: try again in a moment";
/// How often the keys of the open sockets are looked up again.
pub(in crate::server) const RECHECK_EVERY: Duration = Duration::from_millis(500);

/// Why a key opens no more what it opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::server) enum Ended {
    /// It opens nothing at all.
    Key(KeyRefusal),
    /// Its holder may do more or less now.
    RoleChanged,
}

impl Ended {
    fn as_str(self) -> &'static str {
        match self {
            Self::Key(refusal) => refusal.as_str(),
            Self::RoleChanged => "role_changed",
        }
    }

    /// What the person at the other end is told.
    pub(in crate::server) fn close_reason(self) -> &'static str {
        match self {
            Self::Key(KeyRefusal::Unknown) => "this SSH key was removed",
            Self::Key(KeyRefusal::Expired) => "this SSH key has expired",
            Self::Key(KeyRefusal::Idle) => "sign in to the web page to use this SSH key again",
            Self::RoleChanged => "your role has changed: connect again",
        }
    }
}

/// A person who came in through a gateway.
#[derive(Debug)]
pub(in crate::server) struct GatewayLogin {
    pub(super) said: GatewayPass,
    pub(super) record: SshKeyRecord,
    pub(super) role: Role,
    ended: watch::Sender<Option<Ended>>,
}

impl GatewayLogin {
    pub(in crate::server) fn principal(&self) -> Principal {
        let mut principal = Principal::new(self.record.subject_id.clone(), [self.role]);
        principal.tenant_id.clone_from(&self.record.tenant_id);
        principal.scopes.insert("*".to_owned());
        principal.claims = object(json!({
            "gateway": self.said.gateway,
            "ssh_key": self.record.fingerprint,
        }));
        principal.gateway = Some(self.said.gateway.clone());
        principal
    }

    /// Why it is over, if it is.
    pub(in crate::server) fn ended(&self) -> Option<Ended> {
        *self.ended.borrow()
    }

    /// Waits until it is over.
    pub(in crate::server) async fn end(&self) -> Ended {
        let mut ended = self.ended.subscribe();
        // The sender lives in `self`, so waiting cannot fail.
        let why = ended.wait_for(Option::is_some).await;
        why.ok()
            .and_then(|why| *why)
            .unwrap_or(Ended::Key(KeyRefusal::Unknown))
    }
}

/// A socket that a gateway opened. While it is held the key is looked up again
/// and again.
#[derive(Debug)]
pub(in crate::server) struct Visit {
    pub(in crate::server) login: Arc<GatewayLogin>,
    logins: Arc<GatewayLogins>,
    number: u64,
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.logins.visits().remove(&self.number);
    }
}

/// The door a request is at, if it is at one, and the session behind it.
fn door_of(is_websocket: bool, method: &str, path: &str) -> Option<(Door, Option<String>)> {
    if is_websocket {
        let id = path.strip_prefix("/ws/browser/")?.strip_suffix("/term")?;
        let is_id = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
        let id = Some(id).filter(|id| !id.is_empty() && id.chars().all(is_id));
        return id.map(|id| (Door::Open, Some(id.to_owned())));
    }
    match (method, path) {
        ("POST", "/api/gateway/key") => Some((Door::Key, None)),
        ("GET", "/api/gateway/sessions") => Some((Door::Sessions, None)),
        _ => None,
    }
}

/// A request that carries a pass.
#[derive(Debug)]
pub(in crate::server) struct Knock {
    authorization: Vec<String>,
    /// Whether a cookie or an API key came with it.
    other_credentials: bool,
    /// The door it knocks at and, where there is one, the session behind it.
    door: Option<(Door, Option<String>)>,
    /// Who sent it: the gateway, or whatever is in front of this server.
    peer: SourceIp,
}

impl Knock {
    /// The knock of a request, if it carries a pass. `path` is decoded.
    pub(in crate::server) fn of(request: &Request, path: &str) -> Option<Self> {
        let headers = request.headers();
        // Whatever is no text cannot be a pass; it stays, so that it counts.
        let authorization = headers.get_all(AUTHORIZATION).iter();
        let authorization: Vec<String> = authorization
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
            .collect();
        carries_pass(&authorization).then(|| Self {
            authorization,
            other_credentials: headers.contains_key(COOKIE) || headers.contains_key(API_KEY_HEADER),
            door: door_of(is_websocket(headers), request.method().as_str(), path),
            peer: SourceIp::of(request.extensions()),
        })
    }
}

/// The people who come through the configured gateways.
pub(in crate::server) struct GatewayLogins {
    pub(super) keys: SshKeys,
    /// Whether each gateway may bring admins, and how often it may ask.
    gateways: HashMap<String, (bool, Mutex<TokenBucket>)>,
    verifier: PassVerifier,
    open: Mutex<BTreeMap<u64, Arc<GatewayLogin>>>,
    next: AtomicU64,
    recheck_every: Duration,
}

impl std::fmt::Debug for GatewayLogins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayLogins").finish_non_exhaustive()
    }
}

impl GatewayLogins {
    /// What lets people in through the configured gateways; `None` if there are
    /// none. Startup validation has read their keys and the address before; what
    /// cannot be read lets nobody in.
    pub(in crate::server) fn from_config(
        config: &UtermServerConfig,
        plane: Arc<dyn Engine>,
        clock: SharedClock,
        recheck_every: Duration,
    ) -> Option<Self> {
        let auth = &config.auth;
        if auth.gateways.is_empty() {
            return None;
        }
        let keys = auth.gateways.iter().filter_map(|gateway| {
            let key = GatewayKey::from_pem(&gateway.public_key).ok()?;
            Some((gateway.id.clone(), key))
        });
        let rules = PassRules {
            gateways: keys.collect(),
            audience: pass_audience(&config.server.public_base_url).unwrap_or_default(),
            clock_skew_s: auth.clock_skew_seconds,
            started_at: clock.wall(),
        };
        let gateways = auth.gateways.iter().filter_map(|gateway| {
            let bucket = TokenBucket::new(LOOKUPS_PER_S, None, Arc::clone(&clock)).ok()?;
            Some((
                gateway.id.clone(),
                (gateway.allow_admin, Mutex::new(bucket)),
            ))
        });
        Some(Self {
            gateways: gateways.collect(),
            verifier: PassVerifier::new(rules),
            keys: SshKeys::new(plane, auth.ssh_key_max_idle_days, clock),
            open: Mutex::default(),
            next: AtomicU64::new(0),
            recheck_every,
        })
    }

    /// Who knocks; `None` at the door [`Door::Key`] for a key that opens
    /// nothing.
    ///
    /// # Errors
    /// 401 or 429, after it was written to the audit trail why.
    pub(in crate::server) async fn admit(
        &self,
        state: &AppState,
        knock: Knock,
    ) -> Result<Option<Arc<GatewayLogin>>, ApiError> {
        let judged = self.judge(state, knock).await;
        if let Err(refusal) = &judged {
            let status = refusal.status().as_u16();
            crate::server::log_info(&format!("gateway_login_refused status={status}"));
        }
        judged
    }

    /// What the pass of `knock` says; else what may be said of it in the audit
    /// trail, why it opens nothing, and the answer.
    fn verified(
        &self,
        knock: &Knock,
    ) -> Result<GatewayPass, (Option<Box<GatewayPass>>, &'static str, ApiError)> {
        let Some((door, session_id)) = &knock.door else {
            // Not even read: whatever it says, it opens nothing here.
            return Err((None, "no_door", ApiError::unauthenticated()));
        };
        let request = PassRequest {
            authorization: &knock.authorization,
            other_credentials: knock.other_credentials,
            door: *door,
            session_id: session_id.as_deref(),
            now: self.keys.now(),
        };
        let verified = self.verifier.verify(&request, |gateway| {
            let known = self.gateways.get(gateway);
            known.is_some_and(|(_, bucket)| {
                let mut bucket = bucket.lock().unwrap_or_else(PoisonError::into_inner);
                bucket.allow()
            })
        });
        verified.map_err(|PassRefused { reason, said }| {
            let answer = match reason {
                PassRefusal::Rate => {
                    ApiError::detail(StatusCode::TOO_MANY_REQUESTS, "too many requests")
                }
                // A gateway ends the visit of whoever is not let in.
                PassRefusal::BeforeStart => {
                    ApiError::detail(StatusCode::SERVICE_UNAVAILABLE, JUST_STARTED)
                }
                _ => ApiError::unauthenticated(),
            };
            (said, reason.as_str(), answer)
        })
    }

    async fn judge(
        &self,
        state: &AppState,
        knock: Knock,
    ) -> Result<Option<Arc<GatewayLogin>>, ApiError> {
        let peer = &knock.peer;
        let said = match self.verified(&knock) {
            Ok(said) => said,
            Err((said, reason, answer)) => {
                let detail = json!({"reason": reason});
                record(
                    state,
                    "gateway.refused",
                    said.as_deref(),
                    None,
                    peer,
                    detail,
                )
                .await;
                return Err(answer);
            }
        };
        let found = self.keys.look_up(&said.fingerprint, said.act == Door::Open);
        let failed = |error: ControlPlaneError| {
            ApiError::internal("gateway_login_failed", &error, crate::server::SERVER_FAILED)
        };
        match found.await.map_err(failed)? {
            Err((key, why)) => {
                let detail = json!({"reason": why.as_str()});
                let (said, key) = (Some(&said), key.as_ref());
                record(state, "gateway.refused", said, key, peer, detail).await;
                if said.is_some_and(|said| said.act == Door::Key) {
                    Ok(None)
                } else {
                    Err(ApiError::unauthenticated())
                }
            }
            Ok(key) => {
                let role = self.role(&said.gateway, &key);
                if said.act != Door::Key {
                    let detail = json!({"role": role.as_str()});
                    record(
                        state,
                        "gateway.login",
                        Some(&said),
                        Some(&key),
                        peer,
                        detail,
                    )
                    .await;
                }
                Ok(Some(Arc::new(GatewayLogin {
                    said,
                    record: key,
                    role,
                    ended: watch::Sender::new(None),
                })))
            }
        }
    }

    fn role(&self, gateway: &str, record: &SshKeyRecord) -> Role {
        let role = role_of(record);
        let may_bring_admins = self
            .gateways
            .get(gateway)
            .is_some_and(|(admins, _)| *admins);
        if may_bring_admins {
            role
        } else {
            role.min(Role::Operator)
        }
    }

    fn visits(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<GatewayLogin>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many sockets it watches.
    #[cfg(test)]
    pub(super) fn watched(&self) -> usize {
        self.visits().len()
    }

    /// Watches the key of `login` for as long as the answer is held.
    pub(in crate::server) fn opened(self: Arc<Self>, login: Arc<GatewayLogin>) -> Visit {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        self.visits().insert(number, Arc::clone(&login));
        Visit {
            login,
            logins: self,
            number,
        }
    }

    /// Ends what was opened with keys that would not open it now, of all or
    /// `only` of one; how many ended.
    pub(super) async fn recheck(
        &self,
        state: &AppState,
        only: Option<&str>,
    ) -> Result<usize, ControlPlaneError> {
        let is_meant =
            |login: &GatewayLogin| only.is_none_or(|key| login.record.fingerprint == key);
        let logins: Vec<_> = self
            .visits()
            .iter()
            .filter(|(_, login)| is_meant(login))
            .map(|(number, login)| (*number, Arc::clone(login)))
            .collect();
        if logins.is_empty() {
            return Ok(0);
        }
        let fingerprint = |login: &GatewayLogin| login.record.fingerprint.clone();
        let fingerprints: BTreeSet<String> =
            logins.iter().map(|(_, login)| fingerprint(login)).collect();
        let records = self.keys.look_up_all(fingerprints).await?;
        let mut ended = 0;
        for (number, login) in logins {
            let now = records.get(&login.record.fingerprint);
            let Some(why) = self.why_ended(&login, now) else {
                continue;
            };
            if self.visits().remove(&number).is_none() {
                continue;
            }
            login.ended.send_replace(Some(why));
            ended += 1;
            let (said, key) = (Some(&login.said), Some(&login.record));
            let (peer, detail) = (SourceIp(String::new()), json!({"reason": why.as_str()}));
            record(state, "gateway.closed", said, key, &peer, detail).await;
        }
        Ok(ended)
    }

    fn why_ended(&self, login: &GatewayLogin, now: Option<&SshKeyRecord>) -> Option<Ended> {
        let was = &login.record;
        // Removed and registered again, it is another key.
        #[allow(clippy::float_cmp)] // The same number, read twice.
        let is_same = |now: &&SshKeyRecord| {
            now.created_at == was.created_at
                && now.tenant_id == was.tenant_id
                && now.subject_id == was.subject_id
        };
        let now = now.filter(is_same);
        if let Some(why) = self.keys.why_refused(now) {
            return Some(Ended::Key(why));
        }
        let role = now.map(|record| self.role(&login.said.gateway, record));
        (role != Some(login.role)).then_some(Ended::RoleChanged)
    }

    /// Looks the keys of the open sockets up again and again, until the server
    /// stops.
    pub(super) async fn keep_rechecking(&self, state: &AppState, mut stop: watch::Receiver<bool>) {
        loop {
            let stopping = tokio::time::timeout(self.recheck_every, stop.wait_for(|stop| *stop));
            let stopped = stopping.await.is_ok();
            if stopped {
                return;
            }
            if let Err(error) = self.recheck(state, None).await {
                crate::server::log_error(&format!("gateway_recheck_failed error={error}"));
            }
        }
    }

    /// Lets the SSH keys of whoever just signed in follow them. Their request
    /// goes on whatever happens; the next one tries again.
    pub(in crate::server) async fn follow_sign_in(&self, principal: &Principal) {
        if let Err(error) = self.keys.signed_in(principal).await {
            crate::server::log_error(&format!("ssh_keys_sign_in_failed error={error}"));
        }
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

/// Writes `action` down. What `said` holds was signed by its gateway, or there
/// is none.
async fn record(
    state: &AppState,
    action: &'static str,
    said: Option<&GatewayPass>,
    key: Option<&SshKeyRecord>,
    peer: &SourceIp,
    detail: Value,
) {
    let mut detail = object(detail);
    if let Some(said) = said {
        detail.extend(object(json!({
            "gateway": said.gateway,
            "fingerprint": said.fingerprint,
            "address": said.address,
            "act": said.act.as_str(),
        })));
    }
    let session_id = said.and_then(|said| said.session_id.as_deref());
    let session_id = session_id.unwrap_or("");
    let session_tenant = state.hub.session_tenant(session_id).await;
    Audit {
        action,
        principal: key.map_or("", |key| &key.subject_id),
        tenant_id: key.and_then(|key| key.tenant_id.as_deref()),
        session_id,
        session_tenant_id: session_tenant.as_deref(),
        source: peer,
        detail: Value::Object(detail),
    }
    .record(state)
    .await;
}
