#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""FanOutController — orchestrator for fan-out groups and broadcast input."""

from __future__ import annotations

import asyncio
import re
import time
import uuid
from dataclasses import replace
from typing import TYPE_CHECKING, Any, cast

from provide.uterm.identity import identity_in
from provide.uterm.server._patterns import is_in_output
from provide.uterm.server.bridge.fanout._collector import OutputCollector
from provide.uterm.server.bridge.fanout._divergence import compute_divergence
from provide.uterm.server.bridge.fanout._models import FanOutResult, SessionFanOutResult
from provide.uterm.server.bridge.fanout._store import InMemoryFanOutStore
from provide.uterm.server.bridge.hub.ext import FanOutPolicyGate, PolicyContext, PolicyDecision, without_secrets
from provide.uterm.server.bridge.rest_helpers import compile_expect_regex

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

    from provide.uterm.server.bridge.fanout._collector import OutputCapture
    from provide.uterm.server.bridge.fanout._models import FanOutGroup
    from provide.uterm.server.bridge.fanout._store import FanOutStore
    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.bridge.identity import Principal
    from provide.uterm.server.models import SessionDefinition

_BLOCKED_BY_POLICY = "Command blocked by fan-out policy"


class FanOutGroupRejectedError(ValueError):
    """A group :meth:`FanOutController.create_group` refuses to create.

    Its message is written for the caller and is safe to return to it, which
    is what distinguishes it from any other ``ValueError`` that reaches the
    route (from a pluggable store, say) — those are server faults and are not
    echoed.
    """

    def __init__(self, public_message: str) -> None:
        super().__init__(public_message)
        self.public_message = public_message


class FanOutController:
    """Orchestrates fan-out groups and broadcasts input to multiple sessions."""

    def __init__(
        self,
        hub: TermHub,
        *,
        store: FanOutStore | None = None,
        max_group_size: int = 50,
        fanout_policy_gate: FanOutPolicyGate | None = None,
        is_global_admin: Callable[[Principal], Awaitable[bool]] | None = None,
        resolve_session: Callable[[str], Awaitable[SessionDefinition | None]] | None = None,
        can_read_session: Callable[[Principal, SessionDefinition], Awaitable[bool]] | None = None,
        allow_unknown_members: bool = False,
    ) -> None:
        self._hub = hub
        self._store: FanOutStore = store if store is not None else InMemoryFanOutStore()
        self._max_group_size = max_group_size
        self._fanout_policy_gate = fanout_policy_gate
        self._is_global_admin = is_global_admin
        self._resolve_session = resolve_session
        self._can_read_session = can_read_session
        self.allow_unknown_members = allow_unknown_members
        self._pending_approvals: dict[str, dict[str, Any]] = {}

        # Subscribe to approval expiration to prune pending state
        hub_approvals = getattr(self._hub, "approval_store", None)
        if hub_approvals:
            hub_approvals.subscribe_expired(self._on_approval_expired)

    def _on_approval_expired(self, request: Any) -> None:
        """Prune local state when a fan-out approval times out in the Hub."""
        self._pop_pending_approval(request.id, request.revision)

    def _pop_pending_approval(self, request_id: str, expected_revision: int) -> dict[str, Any] | None:
        """Remove pending fan-out state only for the exact approval revision."""
        pending = self._pending_approvals.get(request_id)
        if pending is None or pending["revision"] != expected_revision:
            return None
        return self._pending_approvals.pop(request_id)

    def _get_fanout_policy_gate(self) -> FanOutPolicyGate:
        if self._fanout_policy_gate is not None:
            return self._fanout_policy_gate

        class NoOpFanOutGate:
            async def intercept_fanout(self, command: str, context: Any, group_id: str) -> PolicyDecision:
                return PolicyDecision(action="allow")

        # ``FanOutPolicyGate`` is a Protocol; ``NoOpFanOutGate`` matches its
        # ``intercept_fanout`` signature structurally. The cast tells mypy
        # that's intentional — runtime checks the Protocol via duck typing.
        return cast("FanOutPolicyGate", NoOpFanOutGate())

    # -- Group CRUD --------------------------------------------------------

    async def create_group(self, group: FanOutGroup, *, principal: str | Principal) -> str:
        """Validate and persist a new fan-out group. Returns the group_id."""
        if len(group.worker_ids) > self._max_group_size:
            msg = f"Group size {len(group.worker_ids)} exceeds max {self._max_group_size}"
            raise FanOutGroupRejectedError(msg)
        # error_pattern is caller-supplied and re.search'd against every output
        # delta — an unbounded or pathological pattern is a ReDoS vector. Bound
        # its length and validate it compiles at creation time (the REST route
        # maps PromptRegexError to a 400 carrying its message) rather than
        # letting it reach the per-delta match path.
        compile_expect_regex(group.error_pattern)
        group.created_by = self._principal_id(principal)
        await self._store.save(group)
        return group.group_id

    async def delete_group(self, group_id: str, *, principal: str) -> None:
        """Delete a fan-out group. Only the creator can delete."""
        group = await self._authorized_group(group_id, principal)
        if group is not None:
            await self._store.delete(group_id)

    async def get_group(self, group_id: str, *, principal: str) -> FanOutGroup | None:
        """Retrieve a group if *principal* is the creator or a grantee."""
        return await self._authorized_group(group_id, principal)

    async def list_groups(self, principal: str) -> list[FanOutGroup]:
        """List all groups visible to the given principal."""
        return await self._store.list_for_principal(principal)

    async def grant_access(self, group_id: str, grantee: str, *, principal: str) -> None:
        """Add *grantee* to the group's grants list. Only the creator can grant."""
        await self._store.grant_access(group_id, grantee, principal)

    @staticmethod
    def _principal_id(principal: str | Principal) -> str:
        return principal if isinstance(principal, str) else identity_in(principal.tenant_id, principal.subject_id)

    async def _authorized_group(self, group_id: str, principal: str | Principal) -> FanOutGroup | None:
        """Return group if *principal* is the creator or a grantee, else None."""
        group = await self._store.get(group_id)
        if group is None:
            return None
        principal_id = self._principal_id(principal)
        if group.created_by == principal_id or principal_id in group.grants:
            return group
        return None

    def _authorizers(
        self,
    ) -> (
        tuple[
            Callable[[Principal], Awaitable[bool]],
            Callable[[str], Awaitable[SessionDefinition | None]],
            Callable[[Principal, SessionDefinition], Awaitable[bool]],
        ]
        | None
    ):
        """Every authorizer at once, or None if any of them is unwired.

        Returned together so a caller that passes the check holds non-optional
        references, rather than re-testing each one at every use.
        """
        if self._is_global_admin is None or self._resolve_session is None or self._can_read_session is None:
            return None
        return self._is_global_admin, self._resolve_session, self._can_read_session

    @property
    def authorization_ready(self) -> bool:
        """Whether every authorizer the controller needs is wired.

        A controller missing one cannot judge access at all, so callers refuse
        rather than proceed on whatever the remaining ones happen to allow.
        """
        return self._authorizers() is not None

    async def validate_members(self, worker_ids: list[str], principal: Principal) -> tuple[list[str], list[str]]:
        """Return currently authorized and refused members for a principal.

        A resolver or authorizer that raises refuses the member: failing to
        decide access is not access. This is the controller's own view, used to
        narrow a dispatch to the members the caller may still reach — group
        admission is decided by the routes against the session registry, so
        that a controller wired to a wider view cannot widen access.
        """
        if self._resolve_session is None or self._can_read_session is None:
            return [], list(worker_ids)
        allowed: list[str] = []
        refused: list[str] = []
        for worker_id in worker_ids:
            try:
                definition = await self._resolve_session(worker_id)
                readable = definition is not None and await self._can_read_session(principal, definition)
            except Exception:
                readable = False
            (allowed if readable else refused).append(worker_id)
        return allowed, refused

    @staticmethod
    def _error_result(group_id: str, data: str, error: str) -> FanOutResult:
        """Build an explicit fail-closed result without dispatch side effects."""
        return FanOutResult(
            group_id=group_id,
            send_id=uuid.uuid4().hex,
            command=data,
            sent_at=time.time(),
            results=[],
            divergent_sessions=[],
            failed_sessions=[],
            error=error,
        )

    async def _authorized_dispatch_snapshot(
        self,
        group_id: str,
        data: str,
        principal: Principal | None,
    ) -> tuple[FanOutGroup | None, list[str], FanOutResult | None]:
        """Authorize a caller and create the only snapshot accepted by dispatch."""
        if principal is None or isinstance(principal, str):
            return None, [], self._error_result(group_id, data, "authenticated principal required")
        authorizers = self._authorizers()
        if authorizers is None:
            return None, [], self._error_result(group_id, data, "fan-out authorization is unavailable")
        is_global_admin, _, _ = authorizers
        try:
            is_admin = await is_global_admin(principal)
        except Exception:
            return None, [], self._error_result(group_id, data, "fan-out authorization failed")
        if not is_admin:
            return None, [], self._error_result(group_id, data, "global admin role required")

        group = await self._store.get(group_id)
        if group is None:
            return None, [], self._error_result(group_id, data, "fan-out group not found")
        principal_id = self._principal_id(principal)
        if group.created_by != principal_id and principal_id not in group.grants:
            return None, [], self._error_result(group_id, data, "fan-out group not found")

        allowed, refused = await self.validate_members(list(group.worker_ids), principal)
        return replace(group, worker_ids=allowed), refused, None

    @staticmethod
    def _strongest_role(principal: Principal) -> str:
        """Return the principal's strongest normalized policy role."""
        for role in ("admin", "operator", "viewer"):
            if role in principal.roles:
                return role
        return "viewer"

    @staticmethod
    def _append_refused(result: FanOutResult, refused: list[str]) -> FanOutResult:
        for worker_id in refused:
            result.results.append(
                SessionFanOutResult(worker_id=worker_id, ok=False, output_delta=None, elapsed_ms=0, divergent=False)
            )
            result.failed_sessions.append(worker_id)
        return result

    async def _ask_policy(self, group: FanOutGroup, data: str, principal: Principal) -> PolicyDecision:
        """What the fan-out policy says about *principal* sending *data* to the members of *group*.

        A group is of its maker, and what it types in is of the tenant of each member.
        """
        group_id = group.group_id
        tenants = {worker_id: self._hub.session_tenant(worker_id) for worker_id in group.worker_ids}
        context = PolicyContext(
            worker_id=f"group:{group_id}",
            client_id=principal.subject_id,
            tenant_id=principal.tenant_id,
            role=self._strongest_role(principal),
            action="fanout_send",
            metadata={"is_fanout": True, "group_id": group_id, "session_tenant_ids": tenants},
        )
        return await self._get_fanout_policy_gate().intercept_fanout(data, context, group_id)

    # -- Send --------------------------------------------------------------

    async def send(
        self,
        group_id: str,
        data: str,
        *,
        principal: Principal | None,
        quiesce_ms: int | None = None,
        max_response_ms: int | None = None,
    ) -> FanOutResult:
        """Broadcast *data* to all workers in the group and collect results."""
        dispatch_group, refused, auth_error = await self._authorized_dispatch_snapshot(group_id, data, principal)
        if auth_error is not None:
            return auth_error
        if dispatch_group is None:  # pragma: no cover - narrowed by auth_error
            return self._error_result(group_id, data, "fan-out authorization failed")
        assert principal is not None  # the dispatch snapshot rejects a missing principal
        group = dispatch_group

        # 1. Check Policy for Fan-Out
        from provide.uterm.server.bridge.hub.approval_announcements import announce_fanout_hold
        from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus

        decision = await self._ask_policy(group, data, principal)
        if decision.action == "deny":
            return self._error_result(group_id, data, decision.reason or _BLOCKED_BY_POLICY)

        if decision.action == "hold":
            request_id = uuid.uuid4().hex
            approval = ApprovalRequest(
                id=request_id,
                worker_id=f"group:{group_id}",
                submitter_id=principal.subject_id,
                submitter_tenant_id=principal.tenant_id,
                command=data,
                status=ApprovalStatus.PENDING,
                created_at=time.time(),
                expires_at=time.time() + 300,  # 5 min default
                group_id=group_id,
                is_fanout=True,
                worker_ids=tuple(group.worker_ids),
            )
            # A group has no events of its own; those of the sessions it would
            # type in are what somebody who decides about them reads.
            for worker_id in group.worker_ids:
                await self._hub.append_event(
                    worker_id,
                    "terminal.fanout.hold",
                    {
                        "group_id": group_id,
                        "command": without_secrets(data)[:500],
                        "request_id": request_id,
                        "principal": principal.subject_id,
                    },
                )
            hub_approvals = getattr(self._hub, "approval_store", None)
            if hub_approvals is None:
                msg = "fan-out approval store is unavailable"
                raise RuntimeError(msg)
            if not hub_approvals.add(approval):
                msg = "fan-out approval request ID collision"
                raise RuntimeError(msg)
            stored_approval = hub_approvals.get(request_id)
            if stored_approval is None:  # pragma: no cover - add/get are one synchronous store operation
                msg = "fan-out approval request disappeared after creation"
                raise RuntimeError(msg)
            self._pending_approvals[request_id] = {
                "revision": stored_approval.revision,
                "group_id": group_id,
                "command": data,
                "quiesce_ms": quiesce_ms,
                "max_response_ms": max_response_ms,
                "principal": principal,
            }
            await announce_fanout_hold(self._hub, stored_approval)

            return FanOutResult(
                group_id=group_id,
                send_id=request_id,
                command=data,
                sent_at=time.time(),
                results=[],
                divergent_sessions=[],
                failed_sessions=[],
                approval_required=True,
                approval_id=request_id,
            )

        # 2. Standard execution
        q_ms = quiesce_ms if quiesce_ms is not None else group.quiesce_ms
        m_ms = max_response_ms if max_response_ms is not None else group.max_response_ms

        if group.mode == "sequential":
            result = await self._send_sequential(dispatch_group, data, q_ms, m_ms, principal=principal)
        else:
            result = await self._send_parallel(dispatch_group, data, q_ms, m_ms, principal=principal)
        return self._append_refused(result, refused)

    async def release_approved_command(self, request_id: str, *, expected_revision: int) -> FanOutResult | None:
        """Execute a previously held fan-out command after approval."""
        pending = self._pop_pending_approval(request_id, expected_revision)
        if pending is None:
            return None

        group_id = pending["group_id"]
        command = pending["command"]
        principal = pending["principal"]
        q_ms = pending["quiesce_ms"]
        m_ms = pending["max_response_ms"]

        dispatch_group, refused, auth_error = await self._authorized_dispatch_snapshot(group_id, command, principal)
        if auth_error is not None:
            return auth_error
        if dispatch_group is None:  # pragma: no cover - narrowed by auth_error
            return self._error_result(group_id, command, "fan-out authorization failed")
        # The policy may have come to forbid it since. That it would hold the
        # command once more is what the approval is for.
        decision = await self._ask_policy(dispatch_group, command, principal)
        if decision.action == "deny":
            return self._error_result(group_id, command, decision.reason or _BLOCKED_BY_POLICY)

        q_ms = q_ms if q_ms is not None else dispatch_group.quiesce_ms
        m_ms = m_ms if m_ms is not None else dispatch_group.max_response_ms

        if dispatch_group.mode == "sequential":
            result = await self._send_sequential(dispatch_group, command, q_ms, m_ms, principal=principal)
        else:
            result = await self._send_parallel(dispatch_group, command, q_ms, m_ms, principal=principal)
        return self._append_refused(result, refused)

    async def _notify_fanout_observers(self, group: FanOutGroup, data: str, send_id: str, principal: str) -> None:
        """Tell each target session's observers that this input is fan-out-originated,
        so they can distinguish it from a local hijack (ARD multi-session-fanout)."""
        frame = {
            "type": "fanout_input",
            "group_id": group.group_id,
            "send_id": send_id,
            "command": data,
            "from_principal": principal,
        }
        await asyncio.gather(
            *(self._hub.broadcast(wid, frame) for wid in group.worker_ids),
            return_exceptions=True,
        )

    async def _collect(
        self,
        capture: OutputCapture,
        worker_id: str,
        quiesce_ms: int,
        max_response_ms: int,
        started_at: float,
        principal: Principal,
    ) -> tuple[str, int]:
        """What *worker_id* answered, as *principal* may read it, and after how long.

        Divergence and the error pattern are judged by this text too: judged by
        the output itself they would tell the sender what its copy hides.
        """
        output, elapsed_ms = await capture.collect(quiesce_ms=quiesce_ms, max_ms=max_response_ms, started_at=started_at)
        return await self._hub.router.redact_text_for_principal(worker_id, output, principal), elapsed_ms

    # -- Parallel ----------------------------------------------------------

    async def _send_parallel(
        self,
        group: FanOutGroup,
        data: str,
        quiesce_ms: int,
        max_response_ms: int,
        *,
        principal: Principal,
    ) -> FanOutResult:
        send_id = uuid.uuid4().hex
        sent_at = time.time()
        frame = {"type": "input", "data": data, "ts": sent_at}
        captures: list[Any] = []

        try:
            # Preparation is complete for every member before any notification
            # or input, so synchronous worker output cannot race subscription.
            for worker_id in group.worker_ids:
                try:
                    captures.append(await OutputCollector().open(self._hub, worker_id))
                except Exception:
                    captures.append(None)

            ready_indices = [index for index, capture in enumerate(captures) if capture is not None]
            ready_ids = [group.worker_ids[index] for index in ready_indices]
            ready_group = replace(group, worker_ids=ready_ids)
            if ready_ids:
                await self._notify_fanout_observers(ready_group, data, send_id, principal.subject_id)

            async def _send(worker_id: str) -> tuple[bool | BaseException, float]:
                try:
                    accepted = await self._hub.send_worker(worker_id, frame)
                    return accepted, time.monotonic()
                except Exception as exc:
                    return exc, time.monotonic()

            dispatched = await asyncio.gather(*(_send(worker_id) for worker_id in ready_ids))
            send_results: list[tuple[bool | BaseException, float] | None] = [None] * len(group.worker_ids)
            for index, dispatched_item in zip(ready_indices, dispatched, strict=True):
                send_results[index] = dispatched_item

            async def _collect(index: int, started_at: float) -> tuple[str, int]:
                return await self._collect(
                    captures[index], group.worker_ids[index], quiesce_ms, max_response_ms, started_at, principal
                )

            collect_indices: list[int] = []
            tasks: list[asyncio.Task[tuple[str, int]]] = []
            for index in ready_indices:
                sent_item = send_results[index]
                assert sent_item is not None
                accepted, started_at = sent_item
                if accepted is True:
                    collect_indices.append(index)
                    tasks.append(asyncio.create_task(_collect(index, started_at)))

            collected_items: list[tuple[str, int] | BaseException] = (
                await asyncio.gather(*tasks, return_exceptions=True) if tasks else []
            )
            collected: list[tuple[str, int] | BaseException | None] = [None] * len(group.worker_ids)
            for index, collected_item in zip(collect_indices, collected_items, strict=True):
                collected[index] = collected_item

            # Build per-session results
            results: list[SessionFanOutResult] = []
            failed_sessions: list[str] = []
            successful_outputs: list[str] = []
            successful_indices: list[int] = []

            for index, worker_id in enumerate(group.worker_ids):
                sent_item = send_results[index]
                if sent_item is None:
                    item: tuple[str, int] | BaseException | None = None
                else:
                    accepted, _started_at = sent_item
                    item = collected[index] if accepted is True else None
                if isinstance(item, tuple):
                    delta, elapsed = item
                    # A collect that ran out its budget returns like any other
                    # -- it breaks the loop and hands back what it had. Reading
                    # the flag is what keeps a truncated response from being
                    # reported as a complete one.
                    cut_short = bool(getattr(captures[index], "deadline_exceeded", False))
                    results.append(
                        SessionFanOutResult(
                            worker_id=worker_id,
                            ok=not cut_short,
                            output_delta=delta,
                            elapsed_ms=elapsed,
                            divergent=False,
                        )
                    )
                    if cut_short:
                        failed_sessions.append(worker_id)
                    else:
                        successful_outputs.append(delta)
                        successful_indices.append(len(results) - 1)
                else:
                    results.append(
                        SessionFanOutResult(
                            worker_id=worker_id,
                            ok=False,
                            output_delta=None,
                            elapsed_ms=0,
                            divergent=False,
                        )
                    )
                    failed_sessions.append(worker_id)

            # Compute divergence on successful outputs
            divergent_sessions: list[str] = []
            if successful_outputs:
                flags = compute_divergence(successful_outputs, threshold=group.divergence_threshold)
                for flag, idx in zip(flags, successful_indices, strict=True):
                    if flag:
                        results[idx].divergent = True
                        divergent_sessions.append(results[idx].worker_id)

            return FanOutResult(
                group_id=group.group_id,
                send_id=send_id,
                command=data,
                sent_at=sent_at,
                results=results,
                divergent_sessions=divergent_sessions,
                failed_sessions=failed_sessions,
            )
        finally:
            if captures:
                await asyncio.gather(
                    *(capture.close() for capture in captures if capture is not None),
                    return_exceptions=True,
                )

    # -- Sequential --------------------------------------------------------

    async def _send_sequential(
        self,
        group: FanOutGroup,
        data: str,
        quiesce_ms: int,
        max_response_ms: int,
        *,
        principal: Principal,
    ) -> FanOutResult:
        send_id = uuid.uuid4().hex
        sent_at = time.time()
        frame = {"type": "input", "data": data, "ts": sent_at}

        results: list[SessionFanOutResult] = []
        failed_sessions: list[str] = []
        successful_outputs: list[str] = []
        successful_indices: list[int] = []
        stopped = False

        for wid in group.worker_ids:
            if stopped:
                results.append(
                    SessionFanOutResult(
                        worker_id=wid,
                        ok=False,
                        output_delta=None,
                        elapsed_ms=0,
                        divergent=False,
                    )
                )
                failed_sessions.append(wid)
                continue

            try:
                capture = await OutputCollector().open(self._hub, wid)
            except Exception:
                results.append(
                    SessionFanOutResult(
                        worker_id=wid,
                        ok=False,
                        output_delta=None,
                        elapsed_ms=0,
                        divergent=False,
                    )
                )
                failed_sessions.append(wid)
                continue
            try:
                await self._notify_fanout_observers(
                    replace(group, worker_ids=[wid]), data, send_id, principal.subject_id
                )
                ok = await self._hub.send_worker(wid, frame)
                started_at = time.monotonic()
                if not ok:
                    results.append(
                        SessionFanOutResult(
                            worker_id=wid,
                            ok=False,
                            output_delta=None,
                            elapsed_ms=0,
                            divergent=False,
                        )
                    )
                    failed_sessions.append(wid)
                    continue

                delta, elapsed = await self._collect(capture, wid, quiesce_ms, max_response_ms, started_at, principal)
                cut_short = bool(getattr(capture, "deadline_exceeded", False))
                results.append(
                    SessionFanOutResult(
                        worker_id=wid,
                        ok=not cut_short,
                        output_delta=delta,
                        elapsed_ms=elapsed,
                        divergent=False,
                    )
                )
                if cut_short:
                    failed_sessions.append(wid)
                else:
                    successful_outputs.append(delta)
                    successful_indices.append(len(results) - 1)

                if (
                    group.stop_on_first_error
                    and group.error_pattern is not None
                    and await is_in_output(re.compile(group.error_pattern), delta)
                ):
                    stopped = True
            except Exception:
                results.append(
                    SessionFanOutResult(
                        worker_id=wid,
                        ok=False,
                        output_delta=None,
                        elapsed_ms=0,
                        divergent=False,
                    )
                )
                failed_sessions.append(wid)
            finally:
                await capture.close()

        # Compute divergence on successful outputs
        divergent_sessions: list[str] = []
        if successful_outputs:
            flags = compute_divergence(successful_outputs, threshold=group.divergence_threshold)
            for flag, idx in zip(flags, successful_indices, strict=True):
                if flag:
                    results[idx].divergent = True
                    divergent_sessions.append(results[idx].worker_id)

        return FanOutResult(
            group_id=group.group_id,
            send_id=send_id,
            command=data,
            sent_at=sent_at,
            results=results,
            divergent_sessions=divergent_sessions,
            failed_sessions=failed_sessions,
        )
