#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for FanOutController — parallel send and group CRUD."""

from __future__ import annotations

import asyncio
import time
from dataclasses import asdict
from unittest.mock import AsyncMock, MagicMock

import pytest

from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup, FanOutResult
from provide.uterm.server.bridge.hub import EventBus, TermHub
from provide.uterm.server.bridge.hub.ext import PolicyContext, RedactionRule
from provide.uterm.server.bridge.identity import Principal

_ADMIN = Principal(subject_id="admin", roles=frozenset({"admin"}))

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


async def _make_hub_with_workers(*worker_ids: str) -> TermHub:
    """Create a TermHub with EventBus and register workers."""
    hub = TermHub(event_bus=EventBus())
    for wid in worker_ids:
        ws = AsyncMock()
        ws.send_text = AsyncMock()
        await hub.register_worker(wid, ws)
    return hub


def _make_group(worker_ids: list[str], **kwargs: object) -> FanOutGroup:
    return FanOutGroup(
        group_id="g1",
        name="test-group",
        worker_ids=worker_ids,
        created_by="/admin",
        created_at=time.time(),
        quiesce_ms=300,
        max_response_ms=5_000,
        **kwargs,  # type: ignore[arg-type]
    )


# ---------------------------------------------------------------------------
# Parallel send — all connected
# ---------------------------------------------------------------------------


async def test_parallel_send_all_connected() -> None:
    """Three workers all receive input, results are aggregated."""
    hub = await _make_hub_with_workers("w1", "w2", "w3")
    ctrl = FanOutController(hub)
    group = _make_group(["w1", "w2", "w3"])
    await ctrl.create_group(group, principal="/admin")

    async def _emit_output() -> None:
        await asyncio.sleep(0.02)
        for wid in ("w1", "w2", "w3"):
            await hub.append_event(wid, "term", {"data": "ok\n"})

    task = asyncio.create_task(_emit_output())
    result = await ctrl._send_parallel(group, "ls\n", 300, 5_000, principal=_ADMIN)
    await task

    assert result.group_id == "g1"
    assert result.command == "ls\n"
    assert len(result.results) == 3
    assert all(r.ok for r in result.results)
    assert result.failed_sessions == []


async def test_parallel_captures_output_emitted_inside_send() -> None:
    hub = await _make_hub_with_workers("w1", "w2")
    ctrl = FanOutController(hub)
    group = _make_group(["w1", "w2"])

    async def _send_with_immediate_output(worker_id: str, frame: dict[str, object]) -> bool:
        await hub.append_event(worker_id, "term", {"data": f"immediate-{worker_id}"})
        return True

    hub.send_worker = _send_with_immediate_output  # type: ignore[assignment]

    result = await ctrl._send_parallel(group, "id\n", 10, 100, principal=_ADMIN)

    assert [item.output_delta for item in result.results] == ["immediate-w1", "immediate-w2"]


async def test_parallel_duplicate_members_keep_distinct_captures_and_close_each_once(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    hub = MagicMock()
    hub.router.redact_text_for_principal = AsyncMock(side_effect=lambda _worker_id, text, _principal: text)
    hub.broadcast = AsyncMock()
    hub.send_worker = AsyncMock(return_value=True)
    group = _make_group(["w1", "w1"])
    handles: list[MagicMock] = []

    class Collector:
        async def open(self, hub: object, worker_id: str) -> MagicMock:
            handle = MagicMock()
            handle.collect = AsyncMock(return_value=(f"capture-{len(handles) + 1}", 1))
            handle.close = AsyncMock()
            handles.append(handle)
            return handle

    monkeypatch.setattr("provide.uterm.server.bridge.fanout._controller.OutputCollector", Collector)

    result = await FanOutController(hub)._send_parallel(group, "id\n", 10, 100, principal=_ADMIN)

    assert [item.output_delta for item in result.results] == ["capture-1", "capture-2"]
    assert len(handles) == 2
    for handle in handles:
        handle.collect.assert_awaited_once()
        handle.close.assert_awaited_once()


async def test_parallel_capture_open_failure_blocks_member_input(monkeypatch: pytest.MonkeyPatch) -> None:
    hub = MagicMock()
    hub.broadcast = AsyncMock()
    hub.send_worker = AsyncMock(return_value=False)
    group = _make_group(["w1", "w2"])

    class Handle:
        async def collect(self, **kwargs: object) -> tuple[str, int]:
            return "", 0

        async def close(self) -> None:
            return None

    class Collector:
        async def open(self, hub: object, worker_id: str) -> Handle:
            if worker_id == "w1":
                raise RuntimeError("subscription limit")
            return Handle()

    monkeypatch.setattr("provide.uterm.server.bridge.fanout._controller.OutputCollector", Collector)
    result = await FanOutController(hub)._send_parallel(group, "id\n", 10, 100, principal=_ADMIN)

    assert hub.send_worker.await_args_list[0].args[0] == "w2"
    assert all(call.args[0] != "w1" for call in hub.send_worker.await_args_list)
    assert result.failed_sessions == ["w1", "w2"]


async def test_parallel_worker_send_exception_marks_only_that_member_failed(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    hub = MagicMock()
    hub.broadcast = AsyncMock()
    hub.send_worker = AsyncMock(side_effect=RuntimeError("worker vanished"))
    handle = MagicMock()
    handle.collect = AsyncMock(return_value=("unused", 0))
    handle.close = AsyncMock()
    collector = MagicMock()
    collector.open = AsyncMock(return_value=handle)
    monkeypatch.setattr("provide.uterm.server.bridge.fanout._controller.OutputCollector", lambda: collector)

    result = await FanOutController(hub)._send_parallel(_make_group(["w1"]), "id\n", 10, 100, principal=_ADMIN)

    assert result.failed_sessions == ["w1"]
    handle.collect.assert_not_awaited()
    handle.close.assert_awaited_once()


async def test_parallel_rejected_send_closes_all_prepared_captures_once(monkeypatch: pytest.MonkeyPatch) -> None:
    hub = MagicMock()
    hub.broadcast = AsyncMock()
    hub.send_worker = AsyncMock(return_value=False)
    group = _make_group(["w1", "w2"])
    handles: dict[str, MagicMock] = {}

    class Collector:
        async def open(self, hub: object, worker_id: str) -> MagicMock:
            handle = MagicMock()
            handle.close = AsyncMock()
            handle.collect = AsyncMock(return_value=("", 0))
            handles[worker_id] = handle
            return handle

    monkeypatch.setattr("provide.uterm.server.bridge.fanout._controller.OutputCollector", Collector)
    await FanOutController(hub)._send_parallel(group, "id\n", 10, 100, principal=_ADMIN)

    assert set(handles) == {"w1", "w2"}
    for handle in handles.values():
        handle.close.assert_awaited_once()


async def test_parallel_cancellation_closes_all_prepared_captures_once(monkeypatch: pytest.MonkeyPatch) -> None:
    hub = MagicMock()
    hub.broadcast = AsyncMock()
    hub.send_worker = AsyncMock(side_effect=asyncio.CancelledError)
    group = _make_group(["w1", "w2"])
    handles: dict[str, MagicMock] = {}

    class Collector:
        async def open(self, hub: object, worker_id: str) -> MagicMock:
            handle = MagicMock()
            handle.close = AsyncMock()
            handle.collect = AsyncMock(return_value=("", 0))
            handles[worker_id] = handle
            return handle

    monkeypatch.setattr("provide.uterm.server.bridge.fanout._controller.OutputCollector", Collector)
    with pytest.raises(asyncio.CancelledError):
        await FanOutController(hub)._send_parallel(group, "id\n", 10, 100, principal=_ADMIN)

    for handle in handles.values():
        handle.close.assert_awaited_once()


# ---------------------------------------------------------------------------
# Group not found → empty result
# ---------------------------------------------------------------------------


async def test_parallel_send_group_not_found() -> None:
    """Sending to a non-existent group returns an empty result."""
    hub = TermHub(event_bus=EventBus())
    ctrl = FanOutController(hub)

    result = await ctrl.send("nonexistent", "ls\n", principal="/admin")

    assert result.group_id == "nonexistent"
    assert result.results == []
    assert result.failed_sessions == []


# ---------------------------------------------------------------------------
# Max group size enforcement
# ---------------------------------------------------------------------------


async def test_create_group_enforces_max_size() -> None:
    """Creating a group with too many workers raises ValueError."""
    hub = TermHub(event_bus=EventBus())
    ctrl = FanOutController(hub, max_group_size=2)
    group = _make_group(["w1", "w2", "w3"])

    try:
        await ctrl.create_group(group, principal="/admin")
        raise AssertionError("Expected ValueError")
    except ValueError as exc:
        assert "exceeds max" in str(exc)


# ---------------------------------------------------------------------------
# CRUD round-trip: create + list
# ---------------------------------------------------------------------------


async def test_create_group_and_list() -> None:
    """Create a group, then list it back."""
    hub = TermHub(event_bus=EventBus())
    ctrl = FanOutController(hub)
    group = _make_group(["w1"])
    gid = await ctrl.create_group(group, principal="/admin")

    assert gid == "g1"
    groups = await ctrl.list_groups("/admin")
    assert len(groups) == 1
    assert groups[0].group_id == "g1"


# ---------------------------------------------------------------------------
# Delete group
# ---------------------------------------------------------------------------


async def test_delete_group() -> None:
    """Group is gone after deletion."""
    hub = TermHub(event_bus=EventBus())
    ctrl = FanOutController(hub)
    group = _make_group(["w1"])
    await ctrl.create_group(group, principal="/admin")

    await ctrl.delete_group("g1", principal="/admin")
    assert await ctrl.get_group("g1", principal="/admin") is None
    assert await ctrl.list_groups("/admin") == []


# ---------------------------------------------------------------------------
# Grant access
# ---------------------------------------------------------------------------


async def test_grant_access() -> None:
    """Grantee can see the group in list_groups after being granted."""
    hub = TermHub(event_bus=EventBus())
    ctrl = FanOutController(hub)
    group = _make_group(["w1"])
    await ctrl.create_group(group, principal="/admin")

    # Before grant
    assert await ctrl.list_groups("/bob") == []

    # Grant
    await ctrl.grant_access("g1", "/bob", principal="/admin")

    # After grant
    groups = await ctrl.list_groups("/bob")
    assert len(groups) == 1
    assert groups[0].group_id == "g1"


class _HidesTokens:
    """An output policy whose rules depend on who reads."""

    def __init__(self) -> None:
        self.asked: list[PolicyContext] = []

    async def get_redaction_rules(self, context: PolicyContext) -> list[RedactionRule]:
        self.asked.append(context)
        return [] if context.role == "admin" else [RedactionRule(pattern="tok-[a-z]+", replacement="[TOKEN]")]


async def _answer(ctrl: FanOutController, group: FanOutGroup, reader: Principal, **outputs: str) -> FanOutResult:
    async def _send_worker(worker_id: str, frame: dict[str, object]) -> bool:
        await ctrl._hub.append_event(worker_id, "term", {"data": outputs[worker_id]})
        return True

    for worker_id in outputs:
        await ctrl._hub.register_worker(worker_id, AsyncMock())
    ctrl._hub.send_worker = _send_worker  # type: ignore[assignment, method-assign]
    send = ctrl._send_sequential if group.mode == "sequential" else ctrl._send_parallel
    return await send(group, "id\n", 5, 1_000, principal=reader)


@pytest.mark.parametrize("mode", ["parallel", "sequential"])
async def test_the_sender_reads_the_answers_by_the_output_policy(mode: str) -> None:
    """What a browser of the same principal would not be shown is not in the results either."""
    policy = _HidesTokens()
    hub = TermHub(
        event_bus=EventBus(),
        output_policy_gate=policy,
        delegate_roles=True,
        session_tenant={"w1": "acme", "w2": None}.get,
    )
    reader = Principal(subject_id="bob", tenant_id="acme", roles=frozenset({"operator"}))
    group = _make_group(
        ["w1", "w2"], mode=mode, stop_on_first_error=True, error_pattern="tok-b", divergence_threshold=1
    )

    result = await _answer(FanOutController(hub), group, reader, w1="a tok-abc z", w2="a tok-xyz z")

    # Neither the pattern nor the comparison is told what the text hides.
    assert [item.output_delta for item in result.results] == ["a [TOKEN] z", "a [TOKEN] z"]
    assert result.divergent_sessions == result.failed_sessions == []
    assert [asdict(context) for context in policy.asked] == [
        {
            "worker_id": worker_id,
            "client_id": "bob",
            "tenant_id": "acme",
            "session_tenant_id": tenant,
            "role": "operator",
            "action": "output",
            "metadata": {"principal": {"subject_id": "bob", "roles": ["operator"]}},
        }
        for worker_id, tenant in (("w1", "acme"), ("w2", None))
    ]
    shown = await _answer(FanOutController(hub), group, _ADMIN, w1="a tok-abc z", w2="a tok-xyz z")
    assert shown.results[0].output_delta == "a tok-abc z"


@pytest.mark.parametrize("mode", ["parallel", "sequential"])
async def test_an_answer_no_policy_was_given_for_is_not_shown(mode: str) -> None:
    policy = AsyncMock()
    policy.get_redaction_rules.side_effect = RuntimeError("the policy is gone")
    hub = TermHub(event_bus=EventBus(), output_policy_gate=policy)

    result = await _answer(FanOutController(hub), _make_group(["w1"], mode=mode), _ADMIN, w1="secret")

    assert [(item.ok, item.output_delta) for item in result.results] == [(False, None)]
    assert result.failed_sessions == ["w1"]
