// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What exists before the session registry does: the hub and what it reports
//! to.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use async_trait::async_trait;

use super::metrics::Metrics;
use super::registry::SessionRegistry;
use super::visits::{Admission, Visitor};
use crate::hub::{
    ApprovalRequest, BehavioralAuditGate, BehavioralThresholds, BrowserConn, EventBus,
    EventBusOptions, PolicyGate, RateError, RoleResolveError, RoleResolver, SharedClock,
    TelemetrySink, TermHub, TermHubConfig, WebSocketRejection, WorkerFrameOnInvalid,
};
use crate::serverauth::{
    authorization_service_from_config, behavioral_gate_from_config, policy_gate_from_config,
    telemetry_sink_from_config, AuthorizationService, Principal, Role, WebhookTelemetrySink,
};
use crate::serverconfig::{InvalidFramePolicy, SessionDefinition, UtermServerConfig};

/// The hub and its companions, built first because the session registry needs
/// the hub and the hub's role decisions need the registry.
///
/// ```text
/// let core = ServerCore::new(&config, clock, |hub| hub.resume_store = …)?;
/// let registry = Arc::new(MyRegistry::new(core.hub.clone(), …));
/// let server = ServerBuilder::new(config, core, registry).build();
/// ```
#[derive(Clone)]
pub struct ServerCore {
    /// The hub.
    pub hub: TermHub,
    /// The counters the hub reports to.
    pub metrics: Arc<Metrics>,
    /// Who may do what.
    pub authz: Arc<AuthorizationService>,
    /// The time source of everything.
    pub clock: SharedClock,
    pub(super) roles: Arc<BrowserRoles>,
    pub(super) telemetry: Option<Arc<WebhookTelemetrySink>>,
}

impl std::fmt::Debug for ServerCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerCore").finish_non_exhaustive()
    }
}

impl ServerCore {
    /// Builds the hub a configuration describes. `customize` may then set what
    /// the configuration does not decide, such as the resume store and the output
    /// policy, or put something else in the place of what it does. It must leave `resolve_browser_role` alone, which is
    /// how browsers are authorized.
    ///
    /// # Errors
    ///
    /// When a rate limit is not usable.
    pub fn new(
        config: &UtermServerConfig,
        clock: SharedClock,
        customize: impl FnOnce(&mut TermHubConfig),
    ) -> Result<Self, RateError> {
        let metrics = Arc::new(Metrics::new());
        let authz = Arc::new(authorization_service_from_config(
            config,
            Arc::clone(&clock),
        ));
        let allow_adhoc = config.auth.allow_adhoc_browser_observers;
        let roles = Arc::new(BrowserRoles::new(Arc::clone(&authz), allow_adhoc));
        let telemetry = telemetry_sink_from_config(config, &clock);
        let on_metric = metrics.hook();
        let resolver: Arc<dyn RoleResolver> = Arc::<BrowserRoles>::clone(&roles);
        let mut hub = TermHubConfig {
            worker_token: config
                .auth
                .worker_bearer_token
                .as_ref()
                .map(|token| token.expose().to_owned()),
            join_screen_timeout: config.join_screen_timeout,
            worker_frame_on_invalid: match config.worker_frame_on_invalid {
                InvalidFramePolicy::Drop => WorkerFrameOnInvalid::Drop,
                InvalidFramePolicy::Reject => WorkerFrameOnInvalid::Reject,
            },
            browser_rate_limit_per_sec: config.browser_rate_limit_per_sec,
            rest_acquire_rate_limit_per_sec: config.rest_acquire_rate_limit_per_sec,
            rest_send_rate_limit_per_sec: config.rest_send_rate_limit_per_sec,
            max_connections_per_principal: usize::try_from(config.max_connections_per_principal)
                .unwrap_or(1),
            max_workers: usize::try_from(config.max_workers).unwrap_or(1),
            delegate_roles: config.auth.delegate_roles,
            event_bus: Some(Arc::new(EventBus::new(EventBusOptions {
                on_metric: Some(Arc::clone(&on_metric)),
                ..EventBusOptions::default()
            }))),
            on_metric: Some(on_metric),
            policy_gate: policy_gate_from_config(config, &clock)
                .map(|gate| gate as Arc<dyn PolicyGate>),
            output_policy_gate: crate::serverauth::output_gate_from_config(config, &clock),
            behavioral_audit_gate: behavioral_gate_from_config(config, &clock)
                .map(|gate| gate as Arc<dyn BehavioralAuditGate>),
            behavioral_thresholds: BehavioralThresholds {
                max_cps: config.governance.behavioral_max_cps,
                min_jitter: config.governance.behavioral_min_jitter,
            },
            behavioral_audit_interval_s: config.governance.behavioral_audit_interval_s,
            telemetry_sink: telemetry.clone().map(|sink| sink as Arc<dyn TelemetrySink>),
            resolve_browser_role: Some(resolver),
            clock: Some(Arc::clone(&clock)),
            ..TermHubConfig::default()
        };
        customize(&mut hub);
        Ok(Self {
            hub: TermHub::new(hub)?,
            metrics,
            authz,
            clock,
            roles,
            telemetry,
        })
    }
}

/// Whether the command waits for `principal`, who is an admin: the sessions it is
/// for are of their tenant.
///
/// A session that is gone counts for nothing, and when none is left only an admin
/// of the whole server decides.
pub(super) async fn is_for_admin(
    authz: &AuthorizationService,
    registry: &dyn SessionRegistry,
    principal: &Principal,
    held: &ApprovalRequest,
) -> bool {
    let one = std::slice::from_ref(&held.worker_id);
    let ids = if held.is_fanout {
        &held.worker_ids
    } else {
        one
    };
    let mut is_any_there = false;
    for id in ids {
        if let Some(session) = registry.definition(id).await {
            if !authz.belongs(principal, &session).await {
                return false;
            }
            is_any_there = true;
        }
    }
    is_any_there || principal.tenant_id.is_none()
}

/// Decides the role of each browser the hub registers.
///
/// The hub's own idea of a principal carries no scopes and no tenant, so the
/// full one is kept here for as long as the connection lives.
pub(super) struct BrowserRoles {
    authz: Arc<AuthorizationService>,
    allow_adhoc: bool,
    registry: OnceLock<Arc<dyn SessionRegistry>>,
    admitted: Mutex<HashMap<BrowserConn, Caller>>,
}

/// Who opened a browser's connection.
#[derive(Clone)]
pub(super) struct Caller {
    pub(super) principal: Arc<Principal>,
    /// What [`BrowserSocket::only_watches`](crate::hub::BrowserSocket::only_watches)
    /// says of the connection, known once its role is.
    pub(super) only_watches: Arc<AtomicBool>,
    /// What it counts as while it is open.
    pub(super) visit: Option<Visitor>,
}

/// As what somebody gets a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BrowserRole {
    pub(super) role: Role,
    /// See [`Caller::only_watches`].
    pub(super) only_watches: bool,
}

impl BrowserRoles {
    pub(super) fn new(authz: Arc<AuthorizationService>, allow_adhoc: bool) -> Self {
        Self {
            authz,
            allow_adhoc,
            registry: OnceLock::new(),
            admitted: Mutex::default(),
        }
    }

    pub(super) fn bind(&self, registry: Arc<dyn SessionRegistry>) {
        // A core serves one server; a second registry would change nothing.
        let _ = self.registry.set(registry);
    }

    pub(super) fn admitted(&self) -> std::sync::MutexGuard<'_, HashMap<BrowserConn, Caller>> {
        self.admitted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn admit(self: &Arc<Self>, conn: BrowserConn, caller: Caller) -> Admitted {
        self.admitted().insert(conn.clone(), caller);
        Admitted {
            conn,
            roles: Arc::clone(self),
        }
    }

    /// As what `principal` gets the terminal of `session`; `None` if they do
    /// not. A worker that connected on its own has no session.
    pub(super) async fn role_for(
        &self,
        principal: &Principal,
        session: Option<&SessionDefinition>,
    ) -> Option<BrowserRole> {
        let Some(session) = session else {
            // There is no visibility policy to consult, so only an admin of
            // everything may watch it. It is of no tenant, so whoever has one at
            // most watches it.
            let here = principal.tenant_id.is_none();
            if here && self.authz.is_admin(principal).await {
                return Some(BrowserRole {
                    role: Role::Admin,
                    only_watches: false,
                });
            }
            return self.allow_adhoc.then(|| BrowserRole {
                role: if here && self.authz.has_role(principal, Role::Operator) {
                    Role::Operator
                } else {
                    Role::Viewer
                },
                only_watches: !here,
            });
        };
        if !self.authz.can_read_session(principal, session).await {
            return None;
        }
        Some(BrowserRole {
            only_watches: !self.authz.reaches(principal, session).await,
            role: self.authz.resolve_browser_role(principal, session).await,
        })
    }

    async fn role_of(&self, caller: &Caller, worker_id: &str) -> Option<Role> {
        let definition = match self.registry.get() {
            Some(registry) => registry.definition(worker_id).await,
            None => None,
        };
        let session = definition.as_deref();
        let given = self.role_for(&caller.principal, session).await?;
        caller
            .only_watches
            .store(given.only_watches, Ordering::SeqCst);
        if let Some(visit) = &caller.visit {
            visit.note(|who| {
                who.only_watches = Some(given.only_watches);
                who.admission = Some(Admission {
                    role: given.role,
                    adhoc: session.is_none(),
                });
            });
        }
        Some(given.role)
    }
}

#[async_trait]
impl RoleResolver for BrowserRoles {
    async fn resolve_role(
        &self,
        ws: &BrowserConn,
        worker_id: &str,
    ) -> Result<Option<String>, RoleResolveError> {
        let caller = self.admitted().get(ws).cloned();
        let role = match caller {
            Some(caller) => self.role_of(&caller, worker_id).await,
            None => None,
        };
        match role {
            Some(role) => Ok(Some(role.as_str().to_owned())),
            None => Err(RoleResolveError::Rejected(WebSocketRejection::policy(
                "insufficient privileges",
            ))),
        }
    }

    async fn can_decide(&self, ws: &BrowserConn, held: &ApprovalRequest) -> bool {
        let caller = self.admitted().get(ws).cloned();
        let Some((Caller { principal, .. }, registry)) = caller.zip(self.registry.get()) else {
            return false;
        };
        self.authz.is_admin(&principal).await
            && is_for_admin(&self.authz, &**registry, &principal, held).await
    }

    async fn session_tenant(&self, worker_id: &str) -> Option<String> {
        let definition = self.registry.get()?.definition(worker_id).await?;
        definition.tenant_id.clone()
    }
}

/// Forgets a browser's principal when the connection's handler is done.
pub(super) struct Admitted {
    pub(super) conn: BrowserConn,
    roles: Arc<BrowserRoles>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        self.roles.admitted().remove(&self.conn);
    }
}
