// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What exists before the session registry does: the hub and what it reports
//! to.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use async_trait::async_trait;

use super::metrics::Metrics;
use super::registry::SessionRegistry;
use crate::hub::{
    BehavioralAuditGate, BehavioralThresholds, BrowserConn, EventBus, EventBusOptions, PolicyGate,
    RateError, RoleResolveError, RoleResolver, SharedClock, TelemetrySink, TermHub, TermHubConfig,
    WebSocketRejection, WorkerFrameOnInvalid,
};
use crate::serverauth::{
    authorization_service_from_config, behavioral_gate_from_config, policy_gate_from_config,
    telemetry_sink_from_config, AuthorizationService, Principal, Role, WebhookTelemetrySink,
};
use crate::serverconfig::{InvalidFramePolicy, UtermServerConfig};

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
        let roles = Arc::new(BrowserRoles {
            authz: Arc::clone(&authz),
            allow_adhoc: config.auth.allow_adhoc_browser_observers,
            registry: OnceLock::new(),
            admitted: Mutex::default(),
        });
        let telemetry = telemetry_sink_from_config(config, &clock);
        let on_metric = metrics.hook();
        let resolver: Arc<dyn RoleResolver> = Arc::<BrowserRoles>::clone(&roles);
        let mut hub = TermHubConfig {
            worker_token: config
                .auth
                .worker_bearer_token
                .as_ref()
                .map(|token| token.expose().to_owned()),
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

/// Decides the role of each browser the hub registers.
///
/// The hub's own idea of a principal carries no scopes and no tenant, so the
/// full one is kept here for as long as the connection lives.
pub(super) struct BrowserRoles {
    authz: Arc<AuthorizationService>,
    allow_adhoc: bool,
    registry: OnceLock<Arc<dyn SessionRegistry>>,
    admitted: Mutex<HashMap<BrowserConn, Arc<Principal>>>,
}

impl BrowserRoles {
    pub(super) fn bind(&self, registry: Arc<dyn SessionRegistry>) {
        // A core serves one server; a second registry would change nothing.
        let _ = self.registry.set(registry);
    }

    pub(super) fn admitted(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<BrowserConn, Arc<Principal>>> {
        self.admitted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn admit(
        self: &Arc<Self>,
        conn: BrowserConn,
        principal: Arc<Principal>,
    ) -> Admitted {
        self.admitted().insert(conn.clone(), principal);
        Admitted {
            conn,
            roles: Arc::clone(self),
        }
    }

    async fn role_of(&self, principal: &Principal, worker_id: &str) -> Option<Role> {
        let definition = match self.registry.get() {
            Some(registry) => registry.definition(worker_id).await,
            None => None,
        };
        let Some(definition) = definition else {
            // A worker that connected on its own has no visibility policy to
            // consult, so only an admin of everything may watch it.
            if self.authz.is_admin(principal).await {
                return Some(Role::Admin);
            }
            return self.allow_adhoc.then(|| {
                if self.authz.has_role(principal, Role::Operator) {
                    Role::Operator
                } else {
                    Role::Viewer
                }
            });
        };
        if !self.authz.can_read_session(principal, &definition).await {
            return None;
        }
        Some(
            self.authz
                .resolve_browser_role(principal, &definition)
                .await,
        )
    }
}

#[async_trait]
impl RoleResolver for BrowserRoles {
    async fn resolve_role(
        &self,
        ws: &BrowserConn,
        worker_id: &str,
    ) -> Result<Option<String>, RoleResolveError> {
        let principal = self.admitted().get(ws).cloned();
        let role = match principal {
            Some(principal) => self.role_of(&principal, worker_id).await,
            None => None,
        };
        match role {
            Some(role) => Ok(Some(role.as_str().to_owned())),
            None => Err(RoleResolveError::Rejected(WebSocketRejection::policy(
                "insufficient privileges",
            ))),
        }
    }

    async fn can_decide(&self, ws: &BrowserConn) -> bool {
        let principal = self.admitted().get(ws).cloned();
        match principal {
            Some(principal) => self.authz.is_admin(&principal).await,
            None => false,
        }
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
