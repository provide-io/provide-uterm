// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The state every handler shares, and the builder that fills it.

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::sync::watch;

use super::authorizers::FanOutAccess;
use super::core::{BrowserRoles, ServerCore};
use super::error::ApiError;
use super::gateways::{self, GatewayLogins};
use super::login_tickets::LoginTicketStore;
use super::metrics::Metrics;
use super::presence::PresenceBroadcaster;
use super::registry::{RegistryResult, SessionRegistry, WebhookManager};
use super::routes::RouteGroup;
use super::serve::Server;
use super::testmode;
use super::visits::{SessionJudge, Visits};
use super::ws_browser::Paces;
use crate::audit::AuditChain;
use crate::capturestate::CaptureStateStore;
use crate::controlplane::memory::MemoryEngine;
use crate::controlplane::{Config as PlaneConfig, Engine};
use crate::deckmux::DeckMuxPresence;
use crate::fanout::{FanOutController, FanOutControllerConfig, FanOutPolicyGate};
use crate::hub::{BrowserConn, PrincipalRef, SharedClock, TermHub};
use crate::serverauth::{
    identity_provider_from_config, operator_egress, policy_gate_from_config, ApiKeyStore,
    AuthorizationService, Capability, Egress, IdentityProvider, Principal, WebhookTelemetrySink,
};
use crate::serverconfig::{FileProfileStore, SessionDefinition, UtermServerConfig};
use crate::{graphical, recording, tunnel};

/// Runs once the server is ready and before it accepts its first connection.
pub type StartedHook = Arc<dyn Fn(AppState) -> BoxFuture<'static, ()> + Send + Sync>;

/// Makes a group of routes: what each group's file calls `routes`.
pub type RoutesFn = fn(&AppState) -> RouteGroup;

/// A cheap handle to the [`ServerState`], which it dereferences to.
#[derive(Clone)]
pub struct AppState(Arc<ServerState>);

impl Deref for AppState {
    type Target = ServerState;

    fn deref(&self) -> &ServerState {
        &self.0
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState").finish_non_exhaustive()
    }
}

/// Everything a handler may need. An optional part that is absent makes its
/// routes answer that the feature is not available.
#[non_exhaustive]
pub struct ServerState {
    /// The configuration, as startup validation left it.
    pub config: Arc<UtermServerConfig>,
    /// The auth mode the operator wrote; `config.auth.mode` says `jwt` where
    /// this says `dev_token`.
    pub declared_auth_mode: String,
    /// The hub: leases, routing, approvals, the event bus.
    pub hub: TermHub,
    /// Turns credentials into principals. Routes do not call it: see
    /// [`RouteGroup`](super::RouteGroup).
    pub identity: Arc<dyn IdentityProvider>,
    /// Decides what a principal may do.
    pub authz: Arc<AuthorizationService>,
    /// The hosted sessions.
    pub registry: Arc<dyn SessionRegistry>,
    /// Tunnel tokens and invites.
    pub tunnels: Arc<dyn tunnel::Store>,
    /// API keys; `None` when they are off.
    pub api_keys: Option<Arc<ApiKeyStore>>,
    /// One-time loopback login tickets for browser authentication.
    pub login_tickets: Arc<LoginTicketStore>,
    /// Graphical targets.
    pub graphical: Arc<dyn graphical::Registry>,
    /// Saved connection profiles. Its calls do file I/O: wrap them in
    /// `spawn_blocking`.
    pub profiles: Option<Arc<FileProfileStore>>,
    /// Session webhooks.
    pub webhooks: Option<Arc<dyn WebhookManager>>,
    /// Session recordings; a store that keeps nothing by default.
    pub recording: Arc<dyn recording::Store>,
    /// Ended and restorable capture sessions.
    pub capture_state: Option<Arc<CaptureStateStore>>,
    /// The control plane's database.
    pub control_plane: Option<Arc<dyn Engine>>,
    /// The tamper-evident audit log, with `audit.chain_enabled`. The routes
    /// write to it; nobody else should.
    pub audit: Option<Arc<AuditChain>>,
    /// The people who come through SSH gateways, if there are gateways.
    pub(super) gateways: Option<Arc<GatewayLogins>>,
    /// Fan-out groups and dispatch, already authorized against this server's
    /// sessions.
    pub fanout: FanOutController,
    /// Who is watching what, broadcast through the hub.
    pub deckmux: DeckMuxPresence,
    /// The counters.
    pub metrics: Arc<Metrics>,
    /// The time source.
    pub clock: SharedClock,
    /// The way to the operator's webhooks.
    pub egress: Egress,
    /// Reported by `/api/health`.
    pub version: String,
    /// The browser UI's files, if they are served.
    pub frontend_dir: Option<PathBuf>,
    /// `UTERM_TEST_MODE=1`: WebSocket connections need no credentials. For tests only.
    pub test_mode: bool,
    pub(super) roles: Arc<BrowserRoles>,
    /// What is open with a right, and ends with it.
    pub(super) visits: Arc<Visits>,
    /// How the browsers of each session follow it.
    pub(super) paces: Arc<Paces>,
    pub(super) telemetry: Option<Arc<WebhookTelemetrySink>>,
    pub(super) on_started: Option<StartedHook>,
    ready: AtomicBool,
    started_at: OnceLock<f64>,
    stop: watch::Sender<bool>,
}

impl std::fmt::Debug for ServerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerState").finish_non_exhaustive()
    }
}

impl ServerState {
    /// Whether the server is up and not shutting down.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    /// Opens the server for business. [`Server::serve`] does this; a test that
    /// drives [`Server::handler`] does it itself.
    pub fn mark_ready(&self) {
        let _ = self.started_at.set(self.clock.monotonic());
        self.ready.store(true, Ordering::SeqCst);
    }

    /// Stops answering as ready and wakes everything waiting on
    /// [`ServerState::stopping`].
    pub(super) fn begin_shutdown(&self) {
        self.ready.store(false, Ordering::SeqCst);
        self.stop.send_replace(true);
    }

    /// Turns `true` when the server shuts down. Long polls, event streams and
    /// WebSocket handlers must end then.
    #[must_use]
    pub fn stop_signal(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    /// Waits for the shutdown.
    pub async fn stopping(&self) {
        // The sender lives in `self`, so waiting cannot fail.
        let _ = self.stop.subscribe().wait_for(|stop| *stop).await;
    }

    /// Seconds since [`ServerState::mark_ready`].
    #[must_use]
    pub fn uptime_s(&self) -> f64 {
        self.started_at
            .get()
            .map_or(0.0, |started| self.clock.monotonic() - started)
    }

    /// The definition of a session the caller may watch.
    ///
    /// # Errors
    ///
    /// 404 when there is no such session or it is another tenant's, 403 when it
    /// is not the caller's to see.
    pub async fn readable_session(
        &self,
        principal: &Principal,
        session_id: &str,
    ) -> Result<Arc<SessionDefinition>, ApiError> {
        let definition = self.known_session(principal, session_id).await?;
        if self.authz.can_read_session(principal, &definition).await {
            Ok(definition)
        } else {
            Err(ApiError::insufficient())
        }
    }

    /// The definition of a session at whose terminal the caller may do
    /// `capability`, by who they are or by a tunnel's control link.
    ///
    /// # Errors
    ///
    /// As [`ServerState::readable_session`].
    pub async fn drivable_session(
        &self,
        principal: &Principal,
        session_id: &str,
        capability: Capability,
    ) -> Result<Arc<SessionDefinition>, ApiError> {
        let definition = self.known_session(principal, session_id).await?;
        let authz = &self.authz;
        let allowed = authz.can_drive_session(principal, &definition, capability);
        if allowed.await {
            Ok(definition)
        } else {
            Err(ApiError::insufficient())
        }
    }

    /// The definition of a session the caller may watch by who they are,
    /// whatever tunnel link they hold.
    ///
    /// # Errors
    ///
    /// As [`ServerState::readable_session`].
    pub async fn readable_session_without_link(
        &self,
        principal: &Principal,
        session_id: &str,
    ) -> Result<Arc<SessionDefinition>, ApiError> {
        let definition = self.known_session(principal, session_id).await?;
        let authz = &self.authz;
        let allowed = authz.can_read_session_without_link(principal, &definition);
        if allowed.await {
            Ok(definition)
        } else {
            Err(ApiError::insufficient())
        }
    }

    /// The definition of a session the caller may do `capability` to, by who
    /// they are.
    ///
    /// # Errors
    ///
    /// As [`ServerState::readable_session`].
    pub async fn mutable_session(
        &self,
        principal: &Principal,
        session_id: &str,
        capability: Capability,
    ) -> Result<Arc<SessionDefinition>, ApiError> {
        let definition = self.known_session(principal, session_id).await?;
        let allowed = self
            .authz
            .can_mutate_session(principal, &definition, capability)
            .await;
        if allowed {
            Ok(definition)
        } else {
            Err(ApiError::insufficient())
        }
    }

    /// Deletes a session with what is bound to its id: the tunnel credentials,
    /// which would open a later session of the same name, the webhooks, which
    /// would be sent its output, and its graphical consoles. The cutoffs of its share viewers stay
    /// for the same reason.
    ///
    /// # Errors
    ///
    /// The registry's refusal. What is bound to the session then stays.
    pub async fn remove_session(&self, session_id: &str) -> RegistryResult<()> {
        self.registry.delete(session_id).await?;
        self.hub.registry().end_session(session_id);
        let _ = self.tunnels.delete_token(session_id);
        self.tunnels.discard_invites_for_session(session_id);
        self.visits.session_changed(session_id);
        if let Some(webhooks) = &self.webhooks {
            webhooks.forget_session(session_id).await;
        }
        Ok(())
    }

    /// The definition of a session that is there for the caller. One that is not,
    /// another tenant's say, is answered as one that does not exist.
    pub(super) async fn known_session(
        &self,
        principal: &Principal,
        session_id: &str,
    ) -> Result<Arc<SessionDefinition>, ApiError> {
        if let Some(definition) = self.registry.definition(session_id).await {
            if self.authz.can_know_of(principal, &definition).await {
                return Ok(definition);
            }
        }
        Err(ApiError::unknown_session(session_id))
    }

    /// The caller as somebody the hub shows a session to.
    pub(super) async fn reader(
        &self,
        principal: &Principal,
        session: &SessionDefinition,
    ) -> BrowserConn {
        let who = Some(self.hub_principal(principal));
        if self.authz.reaches(principal, session).await {
            BrowserConn::recipient(who)
        } else {
            BrowserConn::onlooker(who)
        }
    }

    /// A caller as the hub knows them, to redact a REST answer by
    /// ([`BrowserConn::recipient`](crate::hub::BrowserConn::recipient)).
    #[must_use]
    pub fn hub_principal(&self, principal: &Principal) -> PrincipalRef {
        PrincipalRef::Principal(principal.into())
    }
}

/// Assembles a [`Server`]. Everything but the arguments of
/// [`ServerBuilder::new`] has a default.
///
/// The configuration must have passed
/// [`validate_startup`](crate::serverauth::validate_startup), which refuses
/// unsafe combinations and turns `dev_token` mode into `jwt`. That rewrite
/// hides the declared mode, so pass it to
/// [`ServerBuilder::declared_auth_mode`].
pub struct ServerBuilder {
    core: ServerCore,
    config: Arc<UtermServerConfig>,
    registry: Arc<dyn SessionRegistry>,
    declared_auth_mode: Option<String>,
    identity: Option<Arc<dyn IdentityProvider>>,
    tunnels: Option<Arc<dyn tunnel::Store>>,
    api_keys: Option<Arc<ApiKeyStore>>,
    login_tickets: Option<Arc<LoginTicketStore>>,
    graphical: Option<Arc<dyn graphical::Registry>>,
    profiles: Option<Arc<FileProfileStore>>,
    webhooks: Option<Arc<dyn WebhookManager>>,
    recording: Option<Arc<dyn recording::Store>>,
    capture_state: Option<Arc<CaptureStateStore>>,
    control_plane: Option<Arc<dyn Engine>>,
    fanout_gate: Option<Arc<dyn FanOutPolicyGate>>,
    egress: Option<Egress>,
    fanout: Option<FanOutController>,
    version: Option<String>,
    frontend_dir: Option<PathBuf>,
    on_started: Option<StartedHook>,
    test_mode: Option<bool>,
    gateway_recheck: Duration,
    extra: Vec<RoutesFn>,
}

impl std::fmt::Debug for ServerBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerBuilder").finish_non_exhaustive()
    }
}

macro_rules! setters {
    ($($(#[$doc:meta])* $name:ident: $type:ty),+ $(,)?) => {
        $(
            $(#[$doc])*
            #[must_use]
            pub fn $name(mut self, $name: $type) -> Self {
                self.$name = Some($name);
                self
            }
        )+
    };
}

impl ServerBuilder {
    /// A server over `core`'s hub and `registry`'s sessions.
    #[must_use]
    pub fn new(
        config: UtermServerConfig,
        core: ServerCore,
        registry: Arc<dyn SessionRegistry>,
    ) -> Self {
        Self {
            core,
            config: Arc::new(config),
            registry,
            declared_auth_mode: None,
            identity: None,
            tunnels: None,
            api_keys: None,
            login_tickets: None,
            graphical: None,
            profiles: None,
            webhooks: None,
            recording: None,
            capture_state: None,
            control_plane: None,
            fanout_gate: None,
            egress: None,
            fanout: None,
            version: None,
            frontend_dir: None,
            on_started: None,
            test_mode: None,
            gateway_recheck: gateways::RECHECK_EVERY,
            extra: Vec::new(),
        }
    }

    setters! {
        /// The auth mode before startup validation rewrote it.
        declared_auth_mode: String,
        /// Who callers are; by default what the configuration says.
        identity: Arc<dyn IdentityProvider>,
        /// Tunnel tokens and invites; by default in memory.
        tunnels: Arc<dyn tunnel::Store>,
        /// Issued API keys; by default a fresh store if they are enabled.
        api_keys: Arc<ApiKeyStore>,
        /// One-time loopback login ticket store; by default a fresh store on the server clock.
        login_tickets: Arc<LoginTicketStore>,
        /// Graphical targets; by default none, in memory.
        graphical: Arc<dyn graphical::Registry>,
        /// Saved connection profiles.
        profiles: Arc<FileProfileStore>,
        /// Session webhooks.
        webhooks: Arc<dyn WebhookManager>,
        /// Session recordings.
        recording: Arc<dyn recording::Store>,
        /// Ended and restorable capture sessions.
        capture_state: Arc<CaptureStateStore>,
        /// The control plane's database.
        control_plane: Arc<dyn Engine>,
        /// Judges fan-out commands; by default the policy webhook of the
        /// configuration, if there is one.
        fanout_gate: Arc<dyn FanOutPolicyGate>,
        /// The way to the operator's webhooks; by default the configuration's.
        egress: Egress,
        /// Fan-out groups and dispatch, with an authorizer and a policy gate of
        /// its own; by default a controller on this server's hub and sessions.
        fanout: FanOutController,
        /// The version to report; by default the crate's.
        version: String,
        /// The browser UI's files.
        frontend_dir: PathBuf,
        /// Runs before the first connection is accepted.
        on_started: StartedHook,
        /// Overrides `UTERM_TEST_MODE`.
        test_mode: bool,
    }

    /// How often the SSH keys of open connections are looked up again.
    #[cfg(test)]
    pub(super) fn gateway_recheck(mut self, every: Duration) -> Self {
        self.gateway_recheck = every;
        self
    }

    /// Serves another group of routes beside the server's own, under the same
    /// rules. An embedder adds its pages this way, and tests their probes.
    #[must_use]
    pub fn routes(mut self, routes: RoutesFn) -> Self {
        self.extra.push(routes);
        self
    }

    /// The server.
    #[must_use]
    pub fn build(self) -> Server {
        let ServerCore {
            hub,
            metrics,
            authz,
            clock,
            roles,
            telemetry,
        } = self.core;
        roles.bind(Arc::clone(&self.registry));
        let api_keys = self.api_keys.or_else(|| {
            let enabled = self.config.auth.api_keys_enabled;
            enabled.then(|| Arc::new(ApiKeyStore::new(Arc::clone(&clock))))
        });
        let identity = self.identity.unwrap_or_else(|| {
            let keys = api_keys.clone();
            identity_provider_from_config(&self.config, keys, Arc::clone(&clock), None)
        });
        let fanout = self.fanout.unwrap_or_else(|| {
            let access = FanOutAccess {
                authz: Arc::clone(&authz),
                registry: Arc::clone(&self.registry),
            };
            let config = FanOutControllerConfig {
                authorizer: Some(Arc::new(access)),
                policy_gate: self.fanout_gate.or_else(|| {
                    let gate = policy_gate_from_config(&self.config, &clock)?;
                    Some(gate as Arc<dyn FanOutPolicyGate>)
                }),
                allow_unknown_members: self.config.fanout_allow_unknown_members,
                clock: Arc::clone(&clock),
                ..FanOutControllerConfig::default()
            };
            FanOutController::new(Arc::new(hub.clone()), config)
        });
        let audit = &self.config.audit;
        let chain_file = audit.chain_file.as_ref().filter(|_| audit.chain_enabled);
        let audit = chain_file.map(|file| {
            let engine = self.control_plane.clone();
            Arc::new(AuditChain::new(file, Arc::clone(&clock), engine))
        });
        // Without a control plane the keys are forgotten at a restart, which
        // startup validation allows on loopback only.
        let plane = self.control_plane.clone();
        let plane = plane.unwrap_or_else(|| Arc::new(MemoryEngine::new(PlaneConfig::default())));
        let recheck = self.gateway_recheck;
        let gateways = GatewayLogins::from_config(&self.config, plane, Arc::clone(&clock), recheck);
        let tunnels = self.tunnels;
        let tunnels = tunnels.unwrap_or_else(|| Arc::new(tunnel::MemStore::new()));
        let judge = SessionJudge::new(
            Arc::clone(&roles),
            Arc::clone(&authz),
            Arc::clone(&self.registry),
            Arc::clone(&tunnels),
            api_keys.clone(),
            Arc::clone(&clock),
        );
        let visits = Visits::new(judge, Arc::clone(&clock));
        self.registry.listen(visits.listener());
        let deckmux = DeckMuxPresence::new(Arc::new(PresenceBroadcaster::new(hub.clone())));
        let declared = self.declared_auth_mode;
        let state = AppState(Arc::new(ServerState {
            declared_auth_mode: declared.unwrap_or_else(|| self.config.auth.mode.clone()),
            egress: self
                .egress
                .unwrap_or_else(|| operator_egress(&self.config.security, &clock)),
            config: self.config,
            hub,
            identity,
            authz,
            registry: self.registry,
            tunnels,
            api_keys,
            login_tickets: self
                .login_tickets
                .unwrap_or_else(|| Arc::new(LoginTicketStore::with_clock(Arc::clone(&clock)))),
            graphical: self
                .graphical
                .unwrap_or_else(|| Arc::new(graphical::InMemoryRegistry::new())),
            profiles: self.profiles,
            webhooks: self.webhooks,
            recording: self
                .recording
                .unwrap_or_else(|| Arc::new(recording::NullStore)),
            capture_state: self.capture_state,
            control_plane: self.control_plane,
            audit,
            gateways: gateways.map(Arc::new),
            fanout,
            deckmux,
            metrics,
            clock,
            version: self.version.unwrap_or_else(|| crate::VERSION.to_owned()),
            frontend_dir: self.frontend_dir,
            test_mode: self.test_mode.unwrap_or_else(testmode::enabled),
            roles,
            visits,
            paces: Arc::default(),
            telemetry,
            on_started: self.on_started,
            ready: AtomicBool::new(false),
            started_at: OnceLock::new(),
            stop: watch::Sender::new(false),
        }));
        Server::new(state, &self.extra)
    }
}
