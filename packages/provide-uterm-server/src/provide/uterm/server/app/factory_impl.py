#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""FastAPI application factory for the hosted terminal server."""

from __future__ import annotations

import asyncio
import contextlib
import time
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING, Any, cast

from fastapi import Depends, FastAPI, HTTPException, WebSocket, status
from starlette.requests import HTTPConnection  # noqa: TC002

from provide.telemetry import get_logger
from provide.uterm.same_secret import same_secret
from provide.uterm.server.api_keys import ApiKeyStore
from provide.uterm.server.app.auth import (
    _is_loopback_host,
    _validate_auth_config,
    _validate_environment_profile,
    _validate_security_config,
)
from provide.uterm.server.app.connectors import _register_builtin_connectors
from provide.uterm.server.app.control_plane import _build_control_plane, _build_durability_capabilities
from provide.uterm.server.app.factory_components import (
    build_governance_gates,
    build_identity_provider,
    build_recording_store,
    initial_metrics,
    log_durability_posture,
    resume_audit_chain,
)
from provide.uterm.server.app.factory_sweeps import (
    _detect_multi_replica_environment,
    cancel_and_drain,
    checkpoint_audit_head,
    node_registry_heartbeat,
    sweep_control_plane_reap,
    sweep_expired_approvals,
    sweep_expired_recordings,
    sweep_expired_sessions,
    sweep_expired_tunnel_tokens,
    sweep_idle_sessions,
    sweep_previous_sessions,
)
from provide.uterm.server.app.factory_tunnel_auth import (
    resolve_tunnel_share_principal,
    resolve_tunnel_ws_worker_principal,
    share_session_patterns,
    with_link,
)
from provide.uterm.server.app.gateways import (
    _build_gateway_logins,
    _validate_gateways,
    admit_through_gateway,
    follow_sign_in,
)
from provide.uterm.server.app.hub_authz import build_require_hub_route_authz
from provide.uterm.server.app.middleware import (
    install_cors_security_telemetry,
    install_request_logging_middleware,
)
from provide.uterm.server.app.posture import compute_security_posture
from provide.uterm.server.app.routes_wiring import install_routers, mount_frontend_assets
from provide.uterm.server.audit import audit_event, configure_audit_chain
from provide.uterm.server.auth import (
    LocalIdentityProvider,
    extract_bearer_token,
    resolve_http_principal,
    resolve_ws_principal,
)
from provide.uterm.server.bridge.hub import ControlPlaneResumeStore, EventBus, ResumeSession, TermHub
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.capture_state import build_capture_state, restore_capture_sessions
from provide.uterm.server.graphical_routes import seed_graphical_targets
from provide.uterm.server.pam_integration import OpenLogins, capture_socket_allowed
from provide.uterm.server.policy import SessionPolicyResolver
from provide.uterm.server.profiles import FileProfileStore
from provide.uterm.server.registry import SessionRegistry
from provide.uterm.server.ushell_web import ushell_send
from provide.uterm.server.vnc_upstream import attach_vnc_upstream_factory
from provide.uterm.server.webhooks import WebhookManager
from provide.uterm.server.withdrawal import Visits
from provide.uterm.server.withdrawal_judge import ADMITTED_ADHOC, ADMITTED_ROLE, SessionJudge
from provide.uterm.server.ws_denial import WebSocketAuthDenied, install_ws_denial_support

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator
    from typing import Protocol

    from provide.uterm.server.audit_chain import AuditChain
    from provide.uterm.server.bridge.identity import IdentityProvider
    from provide.uterm.server.models import ServerConfig, SessionDefinition

    class _GateClient(Protocol):
        """Structural type for a governance webhook gate that pools an HTTP client."""

        async def aclose(self) -> None: ...

    class _Closeable(Protocol):
        """Structural type for the control plane's close."""

        async def close(self) -> None: ...


# ``_detect_multi_replica_environment`` is re-exported (it now lives in
# ``factory_sweeps``) to keep this module's public import surface unchanged.
__all__ = ["_detect_multi_replica_environment", "create_server_app"]

logger = get_logger(__name__)
# Delay between FastAPI startup completing and the auto-start session loop
# beginning.  Gives the event loop time to finish route/middleware init.
_AUTO_START_DELAY_S = 0.15


async def _aclose_webhook_gates(*gates: _GateClient | None) -> None:
    """Release the pooled HTTP client held by each configured webhook gate.

    Extracted from the app lifespan deliberately: coverage.py on Python 3.11
    mis-tracks branch arcs in the async-generator *resume* after an awaited call
    (the same bug the ``hub.shutdown()`` pragma below works around), so a
    ``for``/``if``/``await`` loop placed in that continuation reads as uncovered
    on 3.11 even when every app-shutdown test drives it. Living in an ordinary
    helper, the loop is tracked correctly on every interpreter and its two
    branches (gate present / gate absent) are directly unit-testable.
    """
    for gate in gates:
        if gate is not None:
            await gate.aclose()


class _ClosedAtTheEnd:
    """Close the control plane whichever way the server ends, a failed start included.

    A database that stays open keeps its thread, and that keeps the process.
    What ended the server is what propagates: a close that also fails is logged
    (``server_control_plane_close_failed``) rather than allowed to replace it.
    After a clean end a close failure propagates as itself.
    A class for the same Python 3.11 coverage reason as ``_aclose_webhook_gates``.
    """

    def __init__(self, control_plane: _Closeable) -> None:
        self._control_plane = control_plane

    async def __aenter__(self) -> None:
        """Nothing is open yet."""

    async def __aexit__(self, _kind: object, ended_by: BaseException | None, _trace: object) -> None:
        try:
            await self._control_plane.close()
        except Exception as close_exc:
            if ended_by is None:
                raise
            logger.warning("server_control_plane_close_failed error=%s", type(close_exc).__name__)


def create_server_app(
    config: ServerConfig,
    hub_class: type[TermHub] | None = None,
    *,
    api_only: bool = False,
) -> FastAPI:
    """Create the standalone reference server application.

    Args:
        config: Server configuration.
        hub_class: Optional TermHub subclass to use instead of the default TermHub.
                   Useful for injecting mixins such as DeckMuxMixin.
        api_only: When True (or ``UTERM_API_ONLY=1`` is set in the environment),
                  skip the frontend-asset presence check.  Useful for headless /
                  API-only deployments and unit tests that don't need the UI.
    """
    import os

    # Look up _validate_frontend_assets via the package namespace so that
    # tests patching ``provide.uterm.server.app._validate_frontend_assets``
    # intercept the call here.
    from provide.uterm.server import app as _app_pkg

    _register_builtin_connectors(config)
    _validate_auth_config(config)
    _validate_security_config(config)
    _validate_environment_profile(config)
    _validate_gateways(config)
    _api_only_env = os.environ.get("UTERM_API_ONLY", "").strip().lower() in {"1", "true", "yes"}
    if not api_only and not _api_only_env:
        _app_pkg._validate_frontend_assets()

    # One structured startup line summarizing the effective security posture
    # (declared environment, bind host, auth mode, active dev opt-outs, and the
    # single ``secure`` boolean) so operators see in one glance whether a config
    # copied between environments still represents a hardened deployment.
    _posture = compute_security_posture(config)
    logger.info(
        "security_posture environment=%s bind=%s auth_mode=%s dev_opt_outs=%s secure=%s",
        _posture["environment"],
        _posture["bind_host"],
        _posture["auth_mode"],
        _posture["dev_opt_outs"],
        _posture["secure"],
    )

    durability_capabilities = _build_durability_capabilities(config).as_dict()

    log_durability_posture(config)

    from provide.uterm.server.authorization import (
        AuthorizationProvider,
        AuthorizationService,
        LocalAuthorizationProvider,
    )
    from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider

    authz_provider: AuthorizationProvider = LocalAuthorizationProvider()
    if config.governance.authz_webhook_url:
        authz_provider = WebhookAuthorizationProvider(
            url=config.governance.authz_webhook_url,
            secret=config.governance.authz_webhook_secret,
            timeout_s=config.governance.authz_webhook_timeout_s,
            egress_proxy_url=config.security.egress_proxy_url,
        )
    authz = AuthorizationService(authz_provider)
    policy = SessionPolicyResolver(config.auth, authz=authz)
    registry: SessionRegistry | None = None
    metrics: dict[str, int] = initial_metrics()
    # Token state values are heterogeneous (str token values, float expiries,
    # int counters); the registry expects ``dict[str, object]`` per-session.
    tunnel_tokens: dict[str, dict[str, object]] = {}
    tunnel_invites: dict[str, dict[str, object]] = {}

    def _inc_metric(name: str, value: int = 1) -> None:
        metrics[name] = metrics.get(name, 0) + value

    share_patterns = share_session_patterns(config.ui)

    async def _require_authenticated(connection: HTTPConnection) -> None:
        async def _resolve_configured_principal(connection: HTTPConnection) -> Principal:
            resolved = await _ask_identity_provider(connection)
            await follow_sign_in(connection, resolved, gateway_logins)
            return resolved

        async def _ask_identity_provider(connection: HTTPConnection) -> Principal:
            # Keep the existing local-auth resolver path (including API-key
            # store lookups) and route webhook mode through the configured IDP.
            request_or_socket: Any = connection
            if isinstance(idp, LocalIdentityProvider):
                if connection.scope.get("type") == "websocket":
                    return await resolve_ws_principal(request_or_socket, config.auth)
                return await resolve_http_principal(request_or_socket, config.auth)

            resolved = await idp.resolve_principal(request_or_socket)
            if resolved is None:
                return Principal(subject_id="anonymous", roles=frozenset({"viewer"}), scopes=frozenset())
            return resolved

        # Before every other way in: whatever else a request with a pass brings
        # counts for nothing.
        if await admit_through_gateway(connection, gateway_logins, _inc_metric):
            return

        # Multi-backend Playwright e2e (UTERM_TEST_MODE=1): mint admin principal
        # for WebSocket so browser pages need no JWT cookie — matches Go/C#
        # TEST_MODE admin on /ws/browser/*/term. Never default-on; production
        # servers must not set this env.
        if connection.scope.get("type") == "websocket" and os.environ.get("UTERM_TEST_MODE") == "1":
            connection.state.uterm_principal = Principal(
                subject_id="test-admin",
                roles=frozenset({"admin"}),
                scopes=frozenset({"*"}),
            )
            return

        link = resolve_tunnel_share_principal(connection, config=config, patterns=share_patterns)
        if link is not None:
            connection.state.uterm_principal = with_link(await _resolve_configured_principal(connection), link)
            return

        # In JWT mode, tunnel workers authenticate with tunnel tokens before
        # falling through to JWT principal resolution.  Without this bypass,
        # per-session /tunnel/{id} tokens would be rejected as anonymous.
        if connection.scope.get("type") == "websocket":
            worker_principal = resolve_tunnel_ws_worker_principal(connection, config=config)
            if worker_principal is not None:
                connection.state.uterm_principal = worker_principal
                return

        # Workers authenticate with a raw bearer token, not a JWT.  Check it
        # before JWT resolution so a valid worker token is never mis-rejected as
        # anonymous when auth.mode='jwt'.
        if (
            config.auth.worker_bearer_token
            and connection.scope.get("type") == "websocket"
            and connection.scope["path"].startswith("/ws/worker/")
        ):
            token = extract_bearer_token(connection.headers)
            if same_secret(token or "", config.auth.worker_bearer_token):
                connection.state.uterm_principal = Principal(
                    subject_id="worker", roles=frozenset({"admin"}), scopes=frozenset({"*"})
                )
                return
        if connection.scope.get("type") == "websocket":
            principal = await _resolve_configured_principal(connection)
            connection.state.uterm_principal = principal
            if principal.subject_id == "anonymous":
                _inc_metric("auth_failures_ws_total")
                logger.info("authn_denied surface=websocket")
                # 401 before the upgrade, matching this server's own HTTP answer
                # below and the Go and C# ports. Starlette's unaided refusal is a
                # pre-accept close, which every ASGI server reports as 403 — an
                # authorization answer to an authentication failure. See
                # ws_denial.py.
                raise WebSocketAuthDenied(status.HTTP_401_UNAUTHORIZED, "authentication required")
            return
        principal = await _resolve_configured_principal(connection)
        connection.state.uterm_principal = principal
        if principal.subject_id == "anonymous":
            _inc_metric("auth_failures_http_total")
            logger.info("authn_denied surface=http")
            raise HTTPException(status_code=status.HTTP_401_UNAUTHORIZED, detail="authentication required")

    _require_hub_route_authz = build_require_hub_route_authz(registry_getter=lambda: registry)

    configured_at = {session.session_id: session.created_at for session in config.sessions}

    async def _on_resume(_token: str, session: ResumeSession) -> bool:
        """Reject resume if the backing session no longer exists or has been recreated."""
        if registry is None:  # pragma: no cover — always initialized before first WS connection
            return True
        session_def = await registry.get_definition(session.worker_id)
        if session_def is None:
            return False
        # One of the configuration is the same as before a restart, though it was
        # created anew with this server.
        if session_def.created_at == configured_at.get(session.worker_id):
            return True
        # Guard against delete-and-recreate: if the session was created after
        # this token was issued, it is a different session and the token is stale.
        return not (session.wall_created_at > 0 and session_def.created_at.timestamp() > session.wall_created_at)

    async def _resolve_browser_role(ws: WebSocket, worker_id: str) -> str:
        principal = getattr(ws.state, "uterm_principal", None)
        if principal is None:
            if isinstance(idp, LocalIdentityProvider):
                principal = await resolve_ws_principal(ws, config.auth)
            else:
                principal = await idp.resolve_principal(ws)
                if principal is None:
                    principal = Principal(subject_id="anonymous", roles=frozenset({"viewer"}), scopes=frozenset())
        session = await registry.get_definition(worker_id) if registry is not None else None
        may = await policy.browser_role(principal, session)
        if may is None:
            raise WebSocketAuthDenied(status.HTTP_403_FORBIDDEN, "insufficient privileges")
        ws.state.uterm_only_watches = may.only_watches
        setattr(ws.state, ADMITTED_ROLE, may.role)
        setattr(ws.state, ADMITTED_ADHOC, session is None)
        return may.role

    # Choose Identity Provider + governance gates based on config.
    api_key_store = ApiKeyStore()
    idp: IdentityProvider = build_identity_provider(config, api_key_store)
    _gates = build_governance_gates(config)
    policy_gate = _gates.policy_gate
    fanout_policy_gate = _gates.fanout_policy_gate
    behavioral_audit_gate = _gates.behavioral_audit_gate
    behavioral_thresholds = _gates.behavioral_thresholds
    telemetry_sink = _gates.telemetry_sink

    control_plane = _build_control_plane(config)

    def _session_tenant(session_id: str) -> str | None:
        return registry.tenant_of(session_id) if registry is not None else None

    gateway_logins = _build_gateway_logins(config, control_plane, _session_tenant)
    # The shared ``ControlPlane`` Protocol intentionally omits the resume-only
    # ``token_store`` method (kept out of the public Protocol so embedders can
    # ship plane backends without resume support).  Concrete plane engines we
    # build here (memory + sqlite) implement it.
    keeps_tokens: Any = control_plane
    resume_store = ControlPlaneResumeStore(keeps_tokens)

    # Default production hub includes DeckMux collaborative presence (mixin).
    # Callers may still pass hub_class=TermHub to opt out, or a custom subclass.
    if hub_class is None:
        from provide.uterm.deckmux import DeckMuxMixin
        from provide.uterm.server.hosted_presence import HostedPresence

        class _DefaultTermHub(DeckMuxMixin, TermHub):
            """Reference server hub with DeckMux presence routing enabled."""

            def __init__(self, **kwargs: Any) -> None:
                super().__init__(**kwargs)
                self.deckmux = HostedPresence(self, lambda name: registry.definition(name) if registry else None)
                self.presence_enabled = self.deckmux.enabled
                self.presence_activity = self.deckmux.activity
                self.reset_turn = self.deckmux.reset

        _hub_class: type[TermHub] = _DefaultTermHub
    else:
        _hub_class = hub_class
    hub = _hub_class(
        resolve_browser_role=_resolve_browser_role,
        session_tenant=_session_tenant,
        on_metric=_inc_metric,
        worker_token=config.auth.worker_bearer_token,
        join_screen_timeout=config.join_screen_timeout,
        worker_frame_on_invalid=config.worker_frame_on_invalid,
        resume_store=resume_store,
        on_resume=_on_resume,
        allow_stale_owner_role_resume=config.allow_stale_owner_role_resume,
        browser_rate_limit_per_sec=config.browser_rate_limit_per_sec,
        rest_acquire_rate_limit_per_sec=config.rest_acquire_rate_limit_per_sec,
        rest_send_rate_limit_per_sec=config.rest_send_rate_limit_per_sec,
        max_connections_per_principal=config.max_connections_per_principal,
        max_workers=config.max_workers,
        event_bus=EventBus(on_metric=_inc_metric),
        policy_gate=policy_gate,
        output_policy_gate=_gates.output_policy_gate,
        identity_provider=idp,
        delegate_roles=getattr(config.auth, "delegate_roles", True),
        behavioral_audit_gate=behavioral_audit_gate,
        behavioral_thresholds=behavioral_thresholds,
        behavioral_audit_interval_s=config.governance.behavioral_audit_interval_s,
        telemetry_sink=telemetry_sink,
    )
    # Attach the fan-out controller so routes and WS dispatch can find it.
    from provide.uterm.server.bridge.fanout import FanOutController

    async def _resolve_fanout_session(worker_id: str) -> SessionDefinition | None:
        return await registry.get_definition(worker_id) if registry is not None else None

    async def _authorize_fanout_session(principal: Principal, session: SessionDefinition) -> bool:
        # A group types, which whoever may only watch does not.
        return await authz.belongs(principal, session) and await authz.can_read_session(principal, session)

    async def _authorize_fanout_admin(principal: Principal) -> bool:
        return await authz.is_admin(principal)

    setattr(  # noqa: B010
        hub,
        "fan_out_controller",
        FanOutController(
            hub=hub,
            fanout_policy_gate=fanout_policy_gate,
            is_global_admin=_authorize_fanout_admin,
            resolve_session=_resolve_fanout_session,
            can_read_session=_authorize_fanout_session,
            allow_unknown_members=config.fanout_allow_unknown_members,
        ),
    )
    # Effective loopback-destination permission = explicit opt-in OR "we are
    # bound to loopback".
    #
    # Why the bind participates: the default bind is 127.0.0.1
    # (``TerminalDefaults.SERVER_HOST``). With ``allow_loopback_destinations``
    # defaulting to False, an out-of-the-box server listened *only* on loopback
    # and simultaneously *refused* loopback webhook destinations. A single-box
    # operator pointing a webhook at their own receiver got a 422 from a
    # listener no remote caller could even reach — the refusal protected
    # nothing and only cost UX. On a routable bind the calculus is different
    # (a loopback destination there means "POST to whatever else is listening
    # on this shared host", a genuine SSRF pivot), so there the key is still
    # required.
    #
    # This is deliberately the same shape as the auth/security posture gates in
    # ``app/auth.py`` — ``_is_loopback_host`` decides how permissive a default
    # may be at ``require_jwt_in_production``, header mode, and
    # ``security.mode='dev'``. Same question, same answer source.
    #
    # The schema is intentionally NOT changed: ``allow_loopback_destinations``
    # stays ``bool = False`` and its *meaning* narrows to "ALSO allow loopback
    # on a routable bind". The key's shape is drift-checked against the Go/C#/TS
    # ports via ``configschema_golden.json``, so changing its ``kind`` would
    # churn all three for no behavioural gain. An explicit ``false`` therefore
    # cannot subtract the bind-derived permission — it is an opt-in, not an
    # opt-out.
    effective_allow_loopback_destinations = config.webhooks.allow_loopback_destinations or _is_loopback_host(
        config.server.host
    )
    webhook_manager = WebhookManager(
        allow_loopback_destinations=effective_allow_loopback_destinations,
        on_metric=_inc_metric,
        # Live reference (NOT a copy) to the tunnel-share token store, so each
        # delivery can ask "is this session shared through a tunnel right now?".
        # Sharing re-exposes a loopback-bound server through a public relay, at
        # which point a loopback webhook destination stops being local-only —
        # see ``WebhookManager._deliver``.
        tunnel_tokens=tunnel_tokens,
        egress_proxy_url=config.security.egress_proxy_url,
    )
    # Annotation detector scans snapshot/send text for security-relevant patterns.
    # Both server and cli extras install the detector. Library-only installs
    # can import this module without loading the annotation package.
    try:
        from provide.uterm.annotation import PatternDetector
    except ImportError as exc:  # pragma: no cover - exercised when extra is omitted
        raise RuntimeError(
            "annotation support not installed; pip install 'provide-uterm-server[annotation]'",
        ) from exc

    recording_store = build_recording_store(config)
    capture_state = build_capture_state(config)

    detector = PatternDetector()

    def _forget_session(session_id: str) -> None:
        webhook_manager.forget_session(session_id)
        hub.registry.end_session(session_id)
        # Its links are gone with it.
        visits.session_changed(session_id)

    visits = Visits(
        SessionJudge(
            policy,
            definition=lambda session_id: registry.definition(session_id) if registry is not None else None,
            tunnel_tokens=tunnel_tokens,
            api_keys=api_key_store,
        )
    )

    registry = SessionRegistry(
        config.sessions,
        hub=hub,
        public_base_url=config.server.public_base_url,
        recording=config.recording,
        recording_store=recording_store,
        worker_bearer_token=config.auth.worker_bearer_token,
        max_sessions=config.server.max_sessions,
        detector=detector,
        tunnel_tokens=tunnel_tokens,
        block_private_connector_targets=config.security.block_private_connector_targets,
        ushell_send=ushell_send(config.security),
        default_visibility=config.security.default_session_visibility,
        capture_state=capture_state,
        capture_socket_mode=config.pam.capture_socket_mode,
        on_removed=_forget_session,
        on_created=visits.session_created,
        on_changed=visits.session_changed,
    )
    profile_store = FileProfileStore(config.profiles.directory)
    # Seed the tenant-scoped graphical-target registry from config. Enabled
    # targets become immutable system/static entries; an invalid target
    # (bad protocol/endpoint) fails startup here rather than at first request.
    graphical_targets = seed_graphical_targets(config)
    # Wire the production RFB dial factory so /gui/vnc can open plain/TLS
    # upstreams for seeded targets (tests may still override hub.vnc_upstream_factory).
    attach_vnc_upstream_factory(hub, graphical_targets, block_private=config.security.block_private_connector_targets)

    @asynccontextmanager
    async def _running(_app: FastAPI) -> AsyncGenerator[None]:
        async def _delayed_boot() -> None:
            # Yield to the event loop so FastAPI finishes its own startup tasks
            # (route registration, middleware init) before we connect sessions.
            await asyncio.sleep(_AUTO_START_DELAY_S)
            await registry.start_auto_start_sessions()

        await control_plane.migrate()
        # Before the sessions auto-start, so a capture session re-created from
        # its file starts with them, its socket bound once the server listens.
        await restore_capture_sessions(
            registry, capture_state, lambda socket_path: capture_socket_allowed(socket_path, config.pam)
        )

        # Adopt logins uterm never heard of: a login that opened while uterm
        # was down left a login record (pam_uterm writes it before notifying).
        # Runs after restore_capture_sessions (so the two never make the same
        # session) and before auto-start. Only in capture mode.
        pam_logins = OpenLogins()
        if config.pam.mode == "capture":
            try:
                from provide.uterm.server.capture_adopt import scan_login_records

                adopted, skipped = await scan_login_records(
                    config.pam,
                    registry,
                    logins=pam_logins,
                    on_metric=_inc_metric,
                    egress_proxy_url=config.security.egress_proxy_url,
                )
                if adopted or skipped:
                    logger.info("capture_sessions_adopted adopted=%s skipped=%s", adopted, skipped)
            except Exception:
                logger.error("capture_sessions_adopt_failed")

        # WORM audit chain (opt-in): resume+verify the chain, then start the
        # periodic head checkpoint.  ``audit_event`` is threaded so the resume
        # helper observes any test-time patch of ``factory_impl.audit_event``.
        audit_chain: AuditChain | None = None
        audit_checkpoint_task: asyncio.Task[None] | None = None
        if config.audit.chain_enabled and config.audit.chain_file:
            audit_chain = await resume_audit_chain(config, control_plane, audit_event=audit_event)
            audit_checkpoint_task = asyncio.create_task(
                checkpoint_audit_head(audit_chain, config=config, control_plane=control_plane)
            )

        boot_task = asyncio.create_task(_delayed_boot())
        boot_task.add_done_callback(
            lambda t: (
                logger.error("auto_start_sessions_failed error=%s", type(t.exception()).__name__)
                if not t.cancelled() and t.exception() is not None
                else None
            )
        )
        sweep_task = asyncio.create_task(
            sweep_expired_tunnel_tokens(tunnel_tokens=tunnel_tokens, tunnel_invites=tunnel_invites, visits=visits)
        )
        approval_sweep_task = asyncio.create_task(sweep_expired_approvals(hub=hub))
        idle_sweep_task = asyncio.create_task(sweep_idle_sessions(config=config, hub=hub))
        retention_sweep_task = asyncio.create_task(sweep_expired_sessions(config=config, registry=registry))
        recording_retention_sweep_task = asyncio.create_task(sweep_expired_recordings(config=config, registry=registry))
        previous_sessions_sweep_task = asyncio.create_task(sweep_previous_sessions(store=capture_state))
        heartbeat_task = asyncio.create_task(node_registry_heartbeat(config=config, hub=hub))
        # Both backends soft-delete (set deleted_at/revoked_at/resolved_at and
        # leave expired rows in place), so both need the reaper to physically
        # prune past the retention cutoff. Schedule it unconditionally.
        reap_task = asyncio.create_task(sweep_control_plane_reap(config=config, control_plane=control_plane))
        gateway_tasks = [] if gateway_logins is None else [asyncio.create_task(gateway_logins.keep_rechecking())]
        pam_task: asyncio.Task[None] | None = None
        with contextlib.suppress(ImportError):
            from provide.uterm.server.pam_integration import run_pam_integration

            pam_task = asyncio.create_task(
                run_pam_integration(config, registry, on_metric=_inc_metric, logins=pam_logins)
            )
        # All startup work complete — mark the app as ready so /readyz and
        # /api/health return 200.  If migrate() raised above (before we reach
        # here), uterm_ready stays False for the lifetime of the process.
        _app.state.uterm_ready = True
        try:
            yield
        finally:
            # Signal draining readiness probes that the pod is going away.
            _app.state.uterm_ready = False
            if pam_task is not None:
                pam_task.cancel()
                with contextlib.suppress(asyncio.CancelledError):
                    await pam_task
            if audit_checkpoint_task is not None:
                # The task and the chain are created together in the startup
                # block above, so the task being set implies the chain is too
                # (narrows AuditChain | None for the head flush below).
                assert audit_chain is not None
                audit_checkpoint_task.cancel()
                with contextlib.suppress(asyncio.CancelledError):
                    await audit_checkpoint_task
                # Flush the latest head on clean shutdown so the persisted
                # anti-rollback anchor reflects every record written this run.
                with contextlib.suppress(Exception):
                    await control_plane.set_audit_head(audit_chain.seq, audit_chain.last_hash)
                # Reset the module global so a re-created app in the same process
                # starts clean (no stale chain).
                configure_audit_chain(None)
            await cancel_and_drain(
                reap_task,
                heartbeat_task,
                previous_sessions_sweep_task,
                recording_retention_sweep_task,
                retention_sweep_task,
                idle_sweep_task,
                approval_sweep_task,
                sweep_task,
                boot_task,
                *gateway_tasks,
            )
            # coverage.py on Python 3.11 mis-tracks this async-generator resume after
            # the awaited cancel_and_drain (covered on 3.12+; run by every app-shutdown test).
            await hub.shutdown()  # pragma: no cover
            await webhook_manager.shutdown()
            # Release the webhook authorization provider's pooled HTTP client
            # (no-op for the local RBAC default, which holds no resources).
            await authz.aclose()
            # Release the pooled HTTP clients held by the governance webhook gates.
            # Delegated to a module-level helper so the branchy close loop is
            # tracked correctly on Python 3.11 (see ``_aclose_webhook_gates``).
            await _aclose_webhook_gates(
                _gates.output_policy_gate, policy_gate, fanout_policy_gate, behavioral_audit_gate, telemetry_sink
            )
            await registry.shutdown()

    @asynccontextmanager
    async def _lifespan(app: FastAPI) -> AsyncGenerator[None]:
        async with _ClosedAtTheEnd(control_plane), _running(app):
            yield

    app = FastAPI(title=config.server.title, lifespan=_lifespan)
    install_ws_denial_support(app)
    app.state.uterm_config = config
    app.state.uterm_policy = policy
    app.state.uterm_authz = authz
    app.state.uterm_hub = hub
    app.state.uterm_registry = registry
    app.state.uterm_visits = visits
    app.state.uterm_capture_state = capture_state
    # Readiness flag — False until the lifespan finishes migrate() + task creation.
    # /readyz and /api/health gate on this so a half-initialized pod never passes
    # a Kubernetes readinessProbe.
    app.state.uterm_ready = False
    app.state.uterm_metrics = metrics
    app.state.uterm_webhooks = webhook_manager
    app.state.uterm_profile_store = profile_store
    app.state.uterm_control_plane = control_plane
    app.state.uterm_durability_capabilities = durability_capabilities
    app.state.uterm_tunnel_tokens = tunnel_tokens
    app.state.uterm_tunnel_invites = tunnel_invites
    app.state.uterm_api_key_store = api_key_store
    app.state.uterm_graphical_targets = graphical_targets
    app.state.uterm_idp = idp
    app.state.uterm_gateway_logins = gateway_logins
    app.state.uterm_startup_time = time.time()

    @app.get("/api/durability/capabilities", dependencies=[Depends(_require_authenticated)])
    async def durability_capabilities_endpoint() -> dict[str, object]:
        return cast("dict[str, object]", app.state.uterm_durability_capabilities)

    install_request_logging_middleware(app, inc_metric=_inc_metric)
    install_routers(
        app,
        config=config,
        hub=hub,
        require_authenticated=_require_authenticated,
        require_hub_route_authz=_require_hub_route_authz,
    )
    install_cors_security_telemetry(app, config=config)
    # Same api_only gate as the frontend-asset presence check above: an
    # API-only/headless server must not require the (possibly unbuilt) bundled
    # UI directory to exist just to mount it.
    if not api_only and not _api_only_env:
        mount_frontend_assets(app, config=config)
    return app
