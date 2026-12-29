#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Core ``SessionRuntime`` Durable Object class shell.

Composes auth, fetch, lifecycle, I/O, and WS-helper mixins.  Holds the
``__init__`` and the meta-loading helpers; everything else is delegated to
the mixin modules in this package.
"""

from __future__ import annotations

import asyncio
import secrets
import time
from time import monotonic
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger, get_tracer
from provide.uterm.cloudflare._session_ids import is_a_shell

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from provide.uterm.cloudflare.bridge.hijack import HijackCoordinator
    from provide.uterm.cloudflare.cf_types import CFWebSocket, DurableObject
    from provide.uterm.cloudflare.config import CloudflareConfig
    from provide.uterm.cloudflare.do.ushell import SessionShell
    from provide.uterm.cloudflare.state.registry import is_described, is_outdated, kv_text
    from provide.uterm.cloudflare.state.store import SqliteStateStore
else:
    try:
        from provide.uterm.cloudflare.bridge.hijack import HijackCoordinator
        from provide.uterm.cloudflare.cf_types import CFWebSocket, DurableObject
        from provide.uterm.cloudflare.config import CloudflareConfig
        from provide.uterm.cloudflare.state.registry import is_described, is_outdated, kv_text
        from provide.uterm.cloudflare.state.store import SqliteStateStore
    except Exception:  # pragma: no cover
        from bridge.hijack import HijackCoordinator
        from cf_types import CFWebSocket, DurableObject
        from config import CloudflareConfig
        from state.registry import is_described, is_outdated, kv_text
        from state.store import SqliteStateStore

from .auth import _AuthMixin
from .fetch import _FetchMixin
from .flow_control import FlowController
from .io import _SessionRuntimeIoMixin
from .lifecycle import _LifecycleMixin
from .withdrawal import _WithdrawalMixin
from .ws_helpers import _WsHelperMixin

logger = get_logger(__name__)
tracer = get_tracer(__name__)

# How long what the registry said of this session is believed.
_ENTRY_TTL_S = 60.0

# How long it is not asked again after it said nothing. Short, because it takes
# a while to show a new session everywhere, and the agent of a tunnel made a
# moment ago comes back until it is let in.
_ENTRY_RETRY_S = 5.0

# How long a browser may read nothing of what it is sent, as long as an idle
# connection to the hosted server lasts.
_BROWSER_IDLE_S = 14_400.0


class SessionRuntime(
    _SessionRuntimeIoMixin,
    _WsHelperMixin,
    _AuthMixin,
    _FetchMixin,
    _LifecycleMixin,
    _WithdrawalMixin,
    DurableObject,
):
    """Durable Object runtime for one worker/session channel."""

    def __init__(self, ctx: Any, env: Any):
        super().__init__(ctx, env)
        from provide.uterm.cloudflare.turns import Turns

        self.config = CloudflareConfig.from_env(env)
        self.turns = Turns(self)
        sql_exec = getattr(getattr(ctx, "storage", object()), "sql", None)
        if sql_exec is None or not hasattr(sql_exec, "exec"):
            raise RuntimeError("Durable Object sqlite storage is required")
        self.store = SqliteStateStore(sql_exec.exec, max_events_per_worker=self.config.limits.max_events_per_worker)
        self.store.migrate()

        self.worker_id = self._derive_worker_id()
        self.hijack = HijackCoordinator()
        self.worker_ws: CFWebSocket | None = None
        self._worker_generation: str | None = None
        self._runtime_incarnation = secrets.token_urlsafe(18)
        self._runtime_activation_seq = 0
        self._runtime_activation_recorded = False
        self.browser_sockets: dict[str, CFWebSocket] = {}
        self.raw_sockets: dict[str, CFWebSocket] = {}
        self.browser_hijack_owner: dict[str, str] = {}
        self.browser_resume_tokens: dict[str, str] = {}
        self._queue_bytes = 0
        self.max_buffer_bytes = self.config.limits.max_buffer_bytes
        # Tier-A backpressure controller (ACK-driven; workerd has no bufferedAmount).
        self._flow_watch: asyncio.Task[None] | None = None
        self._flow = FlowController(
            high_water=self.config.limits.backpressure_high_water_bytes,
            low_water=self.config.limits.backpressure_low_water_bytes,
            ack_grace_s=self.config.limits.backpressure_ack_grace_s,
            room=self.max_buffer_bytes,
            idle_s=_BROWSER_IDLE_S,
        )
        # In-flight webhook-delivery tasks (delivery is offloaded off the broadcast
        # critical path; the set holds references so tasks aren't GC'd mid-flight).
        self._webhook_tasks: set[asyncio.Task[None]] = set()
        self.last_snapshot: dict[str, Any] | None = None
        # The browsers for which the worker was asked for its present screen, and
        # when it was asked last (monotonic); see ``request_screen_for``.
        self._awaiting_screen: set[str] = set()
        self._screen_asked_at: float | None = None
        self.last_analysis: str | None = None
        self.input_mode: str = "hijack"
        self.lifecycle_state: str = "stopped"
        self._deleted_at: float | None = None
        # What the session is. It has a ``visibility`` once somebody said so, and
        # until then the session is an admin's only; see _ensure_entry.
        self.meta: dict[str, Any] = {
            "display_name": self.worker_id,
            "connector_type": "unknown",
            "created_at": 0.0,
            "tags": [],
            "owner": None,
            "tenant_id": None,
        }
        self._meta_stored = False
        # When the Worker last changed the tunnel's tokens, as it said itself.
        self._credentials_at = 0.0
        # What the alarm is set to, see wake_at.
        self._alarm_at: float | None = None
        # Which sockets the object ended itself, until it hears that they are closed.
        self._ended_sockets: set[str] = set()
        # BLAKE2b digests of the tunnel-issued bearer tokens. The plain
        # values exist only in the JSON response of the create/rotate API;
        # the DO never sees them in cleartext. See provide.uterm.tunnel.
        # token_hash for the verify_token helper used at auth sites.
        self._tunnel_worker_token_hash: str | None = None
        self._share_token_hash: str | None = None
        self._control_token_hash: str | None = None
        self._issued_ip: str | None = None
        # Issue-time expiry of the tunnel's share/control tokens (epoch seconds,
        # = issuance/rotation time + the per-tunnel ttl_s). Enforced in the DO's
        # share-cookie auth path so a cookie stops authorizing WS/fetch traffic
        # once the lifetime elapses, mirroring resolve_share_context's HTTP gate.
        self._session_expires_at: float | None = None
        # When the registry is asked of this session the next time. A runtime
        # after a hibernation asks at once: the digests are kept nowhere else.
        self._entry_due_at = float("-inf")
        # The registry could not be asked, so whether it knows the session is open.
        self._registry_unreadable = False
        # Durable Objects are single-addressed, but awaits in a fetch handler can
        # otherwise allow a second redemption to observe the same invite state, and
        # the Worker to change the entry between a read and a write of the runtime's.
        self._entry_lock = asyncio.Lock()
        # A Durable Object is single-threaded, but separate requests can interleave
        # whenever a handler awaits worker I/O.  Keep ownership validation, worker
        # delivery, and lease transitions in one serialized state-owner section.
        self._input_delivery_lock = asyncio.Lock()

        # What stands in the place of a worker in a session that is a shell.
        self._ushell: SessionShell | None = None
        # What was typed of a line there when it was last put away.
        self._typed_before: str | None = None
        # Browsers that nothing could be sent to, until they are let go.
        self._leaving: set[asyncio.Task[None]] = set()

        self._restore_state()
        self.recall_sockets()

    def _derive_worker_id(self) -> str:
        """Whose session this is: the object is named after it.

        A runtime of an older date does not tell an alarm the name. Whoever was
        let in left it in the database, and before that a request brings it.
        """
        name = getattr(getattr(self.ctx, "id", None), "name", None)
        return name if isinstance(name, str) and name else self.store.stored_worker_id() or "default"

    async def _ensure_entry(self) -> None:
        """Take over what the registry says of this session, if it is time to ask.

        The entry holds the digests of the tunnel's tokens and what the session
        is. The digests are read anew every ``_ENTRY_TTL_S``, which is how long
        a revoked token goes on working here: revoking writes nulls over them.
        An entry that is not there is a session that was deleted, and its tokens
        end as well. One that cannot be read says nothing, and what was known
        last stands. Whoever came with a token that has ended goes with it, see
        end_without_right.

        What the session is, is learned once and changed here from then on. As
        long as nobody said, the session is private and nobody's. That is an
        assumption: the registry shows a new session late, so it is stored
        nowhere, and the registry is asked again after ``_ENTRY_RETRY_S``.
        """
        now = monotonic()
        if now < self._entry_due_at:
            return
        entry = await self._read_entry()
        if entry is None:
            self._entry_due_at = now + _ENTRY_RETRY_S
            return
        self._entry_due_at = now + _ENTRY_TTL_S
        self._learn_credentials(entry)
        if not is_described(self.meta) and is_described(entry):
            self._learn_what_it_is(entry)
            return
        self._learn_turn_settings(entry)
        if not is_described(self.meta):
            # What a worker's connection left there says nothing of the session.
            self._entry_due_at = now + _ENTRY_RETRY_S

    def _learn_turn_settings(self, entry: dict[str, Any]) -> None:
        # Kept nowhere else, and so read with the tokens each time.
        from provide.uterm.cloudflare.turns import FIELDS, problem

        self.meta["presence"] = entry.get("presence") is True and problem(entry) is None
        self.turns.overrides = {k: entry[k] for k in FIELDS[1:] if k in entry}
        if not self.meta["presence"]:
            self.turns.reset()

    def _learn_what_it_is(self, entry: dict[str, Any]) -> None:
        self._learn_turn_settings(entry)
        if is_a_shell(self.worker_id):
            self.input_mode = "open" if entry.get("input_mode", "open") == "open" else "hijack"
        self.meta = {
            "display_name": entry.get("display_name") or self.worker_id,
            "connector_type": entry.get("connector_type") or "unknown",
            "created_at": entry.get("created_at") or time.time(),
            "tags": entry.get("tags") or [],
            "visibility": entry["visibility"],
            "owner": entry.get("owner"),
            "tenant_id": entry.get("tenant_id"),
            "presence": self.meta["presence"],
        }

    def _learn_credentials(self, entry: dict[str, Any]) -> None:
        self._tunnel_worker_token_hash = str(entry.get("worker_token_hash") or "") or None
        self._share_token_hash = str(entry.get("share_token_hash") or "") or None
        self._control_token_hash = str(entry.get("control_token_hash") or "") or None
        self._issued_ip = str(entry.get("issued_ip") or "") or None
        exp = entry.get("expires_at")
        self._session_expires_at = float(exp) if isinstance(exp, (int, float)) else None

    def _admit(self) -> None:
        """Put away what only counts for whoever was let in.

        Not earlier: whoever is turned away leaves nothing behind. Nor does
        whoever was let in to delete the session.
        """
        if self._deleted_at is not None:
            return
        self._record_runtime_activation()
        self._store_what_it_is()

    def _store_what_it_is(self) -> None:
        if is_described(self.meta) and not self._meta_stored:
            if is_a_shell(self.worker_id):
                self.store.save_input_mode(self.worker_id, self.input_mode)
            self.store.save_session_meta(self.worker_id, self.meta)
            self._meta_stored = True

    async def _read_entry(self) -> dict[str, Any] | None:
        """This session's entry in the registry, ``{}`` if it has none, ``None`` if nobody can say."""
        self._registry_unreadable = False
        kv = getattr(self.env, "SESSION_REGISTRY", None)
        if kv is None:
            return None
        try:
            raw = await kv_text(kv, f"session:{self.worker_id}")
            entry = loads(raw) if raw is not None else {}
        except Exception as exc:
            logger.warning("registry entry unreadable worker_id=%s: %s", self.worker_id, type(exc).__name__)
            self._registry_unreadable = True
            return None
        if isinstance(entry, dict) and is_outdated(entry, self._credentials_at):
            self._registry_unreadable = True
            return None
        return entry if isinstance(entry, dict) else {}
