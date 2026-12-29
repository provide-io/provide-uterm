#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Unit tests for EventBus."""

from __future__ import annotations

import asyncio
from contextlib import AsyncExitStack
from typing import Any

import pytest

from provide.uterm.server.bridge.hub import event_bus as event_bus_module
from provide.uterm.server.bridge.hub.event_bus import EventBus

# ---------------------------------------------------------------------------
# subscribe + _enqueue: basic delivery
# ---------------------------------------------------------------------------


async def test_subscribe_receives_enqueued_event() -> None:
    bus = EventBus()
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {"screen": "hello"}}
    async with bus.watch("w1") as sub:
        bus._enqueue("w1", event)
        item = await asyncio.wait_for(sub.queue.get(), timeout=1.0)
    assert item == {"worker_id": "w1", **event}


async def test_enqueue_unknown_worker_does_nothing() -> None:
    bus = EventBus()
    bus._enqueue("no-such-worker", {"seq": 1, "ts": 1.0, "type": "x", "data": {}})
    # No subscribers → no-op, no exception


async def test_enqueue_swallows_deliver_exception() -> None:
    """Defensive catch in ``_enqueue``: ``_deliver`` raising must not propagate to callers."""
    bus = EventBus()
    async with bus.watch("w1"):

        def _boom(*_args: object, **_kwargs: object) -> None:
            raise RuntimeError("synthetic deliver failure")

        # Replace _deliver with a raiser. _enqueue must catch and log, not raise.
        # ``setattr`` avoids the mypy ``method-assign`` complaint about replacing
        # bound methods on instances.
        object.__setattr__(bus, "_deliver", _boom)
        bus._enqueue("w1", {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {}})


async def test_multiple_subscribers_all_receive() -> None:
    bus = EventBus()
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {}}
    async with bus.watch("w1") as sub1, bus.watch("w1") as sub2:
        bus._enqueue("w1", event)
        item1 = await asyncio.wait_for(sub1.queue.get(), timeout=1.0)
        item2 = await asyncio.wait_for(sub2.queue.get(), timeout=1.0)
    assert item1["seq"] == 1
    assert item2["seq"] == 1


async def test_fitting_cost_scales_with_distinct_byte_caps_not_subscribers(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    bus = EventBus(max_queue_depth=10, max_subscribers_per_worker=100)
    event: dict[str, Any] = {
        "seq": 1,
        "ts": 1.0,
        "type": "term",
        "data": {"data": "é" * 2_000 + "NEWEST"},
    }
    fit_calls = 0
    serializer_calls = 0
    original_fit = event_bus_module._fit_item_to_bytes
    original_serialize = event_bus_module._serialized_bytes

    def counted_fit(item: dict[str, Any], max_bytes: int) -> tuple[dict[str, Any], int] | None:
        nonlocal fit_calls
        fit_calls += 1
        return original_fit(item, max_bytes)

    def counted_serialize(item: dict[str, Any] | None) -> int:
        nonlocal serializer_calls
        serializer_calls += 1
        return original_serialize(item)

    monkeypatch.setattr(event_bus_module, "_fit_item_to_bytes", counted_fit)
    monkeypatch.setattr(event_bus_module, "_serialized_bytes", counted_serialize)

    async with AsyncExitStack() as stack:
        caps = [256 if index % 2 == 0 else 512 for index in range(100)]
        subscriptions = [await stack.enter_async_context(bus.watch("w1", max_queue_bytes=cap)) for cap in caps]
        bus._enqueue("w1", event)

        assert fit_calls == len(set(caps))
        assert serializer_calls <= 30
        assert all(sub.queue.qsize() == 1 for sub in subscriptions)


async def test_cached_fits_preserve_caps_suffix_and_subscriber_isolation() -> None:
    bus = EventBus(max_queue_depth=10)
    event: dict[str, Any] = {
        "seq": 1,
        "ts": 1.0,
        "type": "term",
        "data": {"data": "é" * 2_000 + "NEWEST"},
    }

    async with (
        bus.watch("w1", max_queue_bytes=256) as small_a,
        bus.watch("w1", max_queue_bytes=256) as small_b,
        bus.watch("w1", max_queue_bytes=512) as large,
    ):
        bus._enqueue("w1", event)
        small_a_item = small_a.queue.get_nowait()
        small_b_item = small_b.queue.get_nowait()
        large_item = large.queue.get_nowait()

    assert small_a_item is not None
    assert small_b_item is not None
    assert large_item is not None
    assert event_bus_module._serialized_bytes(small_a_item) <= 256
    assert event_bus_module._serialized_bytes(small_b_item) <= 256
    assert event_bus_module._serialized_bytes(large_item) <= 512
    assert small_a_item["data"]["data"].endswith("NEWEST")
    assert small_b_item["data"]["data"].endswith("NEWEST")
    assert large_item["data"]["data"].endswith("NEWEST")
    assert len(large_item["data"]["data"].encode("utf-8")) > len(small_a_item["data"]["data"].encode("utf-8"))

    small_a_item["data"]["data"] = "mutated"
    assert small_b_item["data"]["data"].endswith("NEWEST")
    assert large_item["data"]["data"].endswith("NEWEST")
    assert event["data"]["data"].endswith("NEWEST")


# ---------------------------------------------------------------------------
# event_types filter
# ---------------------------------------------------------------------------


async def test_event_types_filter_passes_matching() -> None:
    bus = EventBus()
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {}}
    async with bus.watch("w1", event_types=["snapshot"]) as sub:
        bus._enqueue("w1", event)
        item = await asyncio.wait_for(sub.queue.get(), timeout=1.0)
    assert item["type"] == "snapshot"


async def test_event_types_filter_blocks_non_matching() -> None:
    bus = EventBus()
    snapshot_event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {}}
    input_event = {"seq": 2, "ts": 1.0, "type": "input_send", "data": {}}
    async with bus.watch("w1", event_types=["snapshot"]) as sub:
        bus._enqueue("w1", input_event)
        bus._enqueue("w1", snapshot_event)
        item = await asyncio.wait_for(sub.queue.get(), timeout=1.0)
    assert item["type"] == "snapshot"
    assert sub.queue.empty()


# ---------------------------------------------------------------------------
# pattern filter
# ---------------------------------------------------------------------------


async def test_pattern_filter_passes_matching_screen() -> None:
    bus = EventBus()
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {"screen": "$ ls"}}
    async with bus.watch("w1", pattern=r"\$") as sub:
        bus._enqueue("w1", event)
        item = await asyncio.wait_for(sub.queue.get(), timeout=1.0)
    assert item["seq"] == 1


async def test_pattern_filter_blocks_non_matching_screen() -> None:
    bus = EventBus()
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {"screen": "hello"}}
    async with bus.watch("w1", pattern=r"\$") as sub:
        bus._enqueue("w1", event)
    # Nothing should be in the queue
    assert sub.queue.empty()


async def test_pattern_filter_no_screen_field_blocked() -> None:
    bus = EventBus()
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {}}
    async with bus.watch("w1", pattern=r"prompt") as sub:
        bus._enqueue("w1", event)
    assert sub.queue.empty()


# ---------------------------------------------------------------------------
# Queue overflow — ring buffer semantics
# ---------------------------------------------------------------------------


async def test_queue_overflow_drops_oldest() -> None:
    bus = EventBus(max_queue_depth=2)
    async with bus.watch("w1") as sub:
        for i in range(4):
            bus._enqueue("w1", {"seq": i, "ts": 1.0, "type": "x", "data": {}})
        # Only 2 items fit; oldest two dropped
        assert sub.queue.qsize() == 2
        item1 = sub.queue.get_nowait()
        item2 = sub.queue.get_nowait()
    # Sequences 2 and 3 remain (0 and 1 were dropped)
    assert item1["seq"] == 2
    assert item2["seq"] == 3


async def test_queue_overflow_increments_dropped() -> None:
    bus = EventBus(max_queue_depth=1)
    async with bus.watch("w1") as sub:
        bus._enqueue("w1", {"seq": 1, "ts": 1.0, "type": "x", "data": {}})
        bus._enqueue("w1", {"seq": 2, "ts": 1.0, "type": "x", "data": {}})
    assert sub.dropped >= 1


async def test_subscription_byte_cap_keeps_newest_utf8_suffix() -> None:
    cap = 256
    bus = EventBus(max_queue_depth=50)
    async with bus.watch("w1", max_queue_bytes=cap) as sub:
        bus._enqueue(
            "w1",
            {"seq": 1, "ts": 1.0, "type": "term", "data": {"data": "é" * 2_000 + "NEWEST"}},
        )

        assert sub.queued_bytes <= cap
        item = sub.queue.get_nowait()

    assert item is not None
    assert item["data"]["data"].endswith("NEWEST")
    assert len(item["data"]["data"].encode("utf-8")) <= cap


async def test_subscription_byte_cap_drops_old_events_before_newest() -> None:
    cap = 300
    bus = EventBus(max_queue_depth=50)
    async with bus.watch("w1", max_queue_bytes=cap) as sub:
        for seq in range(20):
            bus._enqueue(
                "w1",
                {"seq": seq, "ts": 1.0, "type": "term", "data": {"data": f"chunk-{seq}-" + "x" * 40}},
            )

        assert sub.queued_bytes <= cap
        items = []
        while not sub.queue.empty():
            items.append(sub.queue.get_nowait())

    assert items[-1]["seq"] == 19
    assert sub.dropped > 0


async def test_unfittable_event_is_dropped_whole_and_counted() -> None:
    """An oversize event with no truncatable text must be dropped, not shipped.

    ``_fit_item_to_bytes`` returns ``None`` when it cannot shrink an oversize
    item (the payload has no string field it may trim). Enqueueing it anyway
    would blow the subscription's byte budget in one go, so the contract is:
    leave the queue untouched, count the drop, and report the metric.
    """
    metrics: list[tuple[str, int]] = []
    bus = EventBus(max_queue_depth=50, on_metric=lambda name, value: metrics.append((name, value)))

    async with bus.watch("w1", max_queue_bytes=32) as sub:
        # ``data.data`` is an int, so there is no text to trim down to 32 bytes.
        bus._enqueue("w1", {"seq": 1, "ts": 1.0, "type": "term", "data": {"data": 10**200}})

        assert sub.queue.empty()
        assert sub.queued_bytes == 0
        assert sub.dropped == 1

    assert metrics == [("event_bus_subscriber_drop_total", 1)]


async def test_byte_cap_is_enforced_on_a_queue_without_byte_tracking() -> None:
    """Byte accounting falls back to measuring the retained items themselves.

    ``watch`` always builds a ``_ByteBoundedQueue``, but ``_deliver``'s
    drop-oldest loop is bounded by ``sub.queued_bytes``. If a subscription on a
    plain ``asyncio.Queue`` reported nothing, that half of the loop condition
    would be dead and the byte cap silently unenforced — the queue would grow to
    ``max_queue_depth`` items regardless of size.
    """
    bus = EventBus(max_queue_depth=50)
    sub = event_bus_module._Subscription(
        sub_id="s1",
        worker_id="w1",
        queue=asyncio.Queue(maxsize=50),
        event_types=None,
        pattern=None,
        max_queue_bytes=300,
    )
    assert sub.queued_bytes == 0

    for seq in range(20):
        bus._deliver(sub, "w1", {"seq": seq, "ts": 1.0, "type": "term", "data": {"data": "x" * 40}})

    retained = list(sub.queue._queue)
    assert sub.queued_bytes == sum(event_bus_module._serialized_bytes(item) for item in retained)
    assert 0 < sub.queued_bytes <= 300
    assert len(retained) < 20
    assert retained[-1]["seq"] == 19
    assert sub.dropped == 20 - len(retained)


def test_fit_item_to_bytes_returns_an_owned_copy_when_already_within_budget() -> None:
    item: dict[str, Any] = {"worker_id": "w1", "type": "term", "data": {"data": "short"}}

    fitted = event_bus_module._fit_item_to_bytes(item, 10_000)

    assert fitted is not None
    copied, size = fitted
    assert copied == item
    assert copied["data"] is not item["data"]
    assert size == event_bus_module._serialized_bytes(item)


def test_fit_item_to_bytes_refuses_an_oversize_event_without_a_data_mapping() -> None:
    """No ``data`` mapping means nothing is safe to trim — refuse the item.

    Trimming the envelope itself would corrupt the event shape, so the fitter
    reports failure and the caller drops the event.
    """
    item: dict[str, Any] = {"worker_id": "w1", "type": "term", "data": "not-a-mapping" * 100}

    assert event_bus_module._fit_item_to_bytes(item, 64) is None


def test_fit_item_to_bytes_refuses_an_oversize_event_whose_text_field_is_not_text() -> None:
    item: dict[str, Any] = {"worker_id": "w1", "type": "snapshot", "data": {"screen": ["a"] * 500}}

    assert event_bus_module._fit_item_to_bytes(item, 64) is None


def test_fit_item_to_bytes_sacrifices_snapshot_raw_tail_to_keep_the_screen() -> None:
    """``raw_tail`` is redundant with ``screen``, so it is dropped first.

    Here the screen fits comfortably but ``raw_tail`` alone busts the budget.
    Without clearing it no truncation of ``screen`` could ever fit, and the
    whole snapshot would be dropped; clearing it keeps the screen intact.
    """
    item: dict[str, Any] = {
        "worker_id": "w1",
        "type": "snapshot",
        "data": {"screen": "PROMPT>", "raw_tail": "t" * 4_000},
    }

    fitted = event_bus_module._fit_item_to_bytes(item, 128)

    assert fitted is not None
    trimmed, size = fitted
    assert trimmed["data"]["screen"] == "PROMPT>"
    assert trimmed["data"]["raw_tail"] == ""
    assert size == event_bus_module._serialized_bytes(trimmed) <= 128
    assert item["data"]["raw_tail"] == "t" * 4_000


def test_fit_item_to_bytes_trims_snapshot_screen_on_a_character_boundary() -> None:
    item: dict[str, Any] = {
        "worker_id": "w1",
        "type": "snapshot",
        "data": {"screen": "é" * 2_000 + "NEWEST", "raw_tail": "é" * 2_000},
    }

    fitted = event_bus_module._fit_item_to_bytes(item, 256)

    assert fitted is not None
    trimmed, size = fitted
    assert trimmed["data"]["raw_tail"] == ""
    assert trimmed["data"]["screen"].endswith("NEWEST")
    assert "�" not in trimmed["data"]["screen"]
    assert size <= 256


# ---------------------------------------------------------------------------
# close_worker — sentinel delivery and cleanup
# ---------------------------------------------------------------------------


async def test_close_worker_delivers_sentinel() -> None:
    bus = EventBus()
    async with bus.watch("w1") as sub:
        bus.close_worker("w1")
        sentinel = await asyncio.wait_for(sub.queue.get(), timeout=1.0)
    assert sentinel is None


async def test_close_worker_removes_subscriptions() -> None:
    bus = EventBus()
    async with bus.watch("w1") as _sub:
        assert bus.subscriber_count("w1") == 1
        bus.close_worker("w1")
        # After close, subscriptions are removed from registry
        assert bus.subscriber_count("w1") == 0
    # After context exit (which also calls _remove), still zero
    assert bus.subscriber_count("w1") == 0


async def test_close_worker_unknown_noop() -> None:
    bus = EventBus()
    bus.close_worker("no-such-worker")  # Should not raise


async def test_close_wakes_all_workers_and_is_idempotent() -> None:
    bus = EventBus()
    async with bus.watch("w1") as first, bus.watch("w2") as second:
        first_wait = asyncio.create_task(first.queue.get())
        second_wait = asyncio.create_task(second.queue.get())

        bus.close()
        bus.close()

        assert await asyncio.wait_for(first_wait, timeout=0.1) is None
        assert await asyncio.wait_for(second_wait, timeout=0.1) is None
        assert bus.subscriber_count("w1") == 0
        assert bus.subscriber_count("w2") == 0


async def test_closed_bus_rejects_cross_generation_delivery() -> None:
    bus = EventBus()
    bus.close()

    async with bus.watch("w1") as sub:
        bus._enqueue("w1", {"seq": 1, "ts": 1.0, "type": "term", "data": {"data": "late"}})
        assert await asyncio.wait_for(sub.queue.get(), timeout=0.1) is None
        assert sub.queue.empty()

    assert bus.subscriber_count("w1") == 0


async def test_close_worker_full_queue_puts_sentinel_anyway() -> None:
    """Sentinel must fit even when queue is full (drops oldest to make room)."""
    bus = EventBus(max_queue_depth=1)
    async with bus.watch("w1") as sub:
        bus._enqueue("w1", {"seq": 1, "ts": 1.0, "type": "x", "data": {}})
        assert sub.queue.full()
        bus.close_worker("w1")
        # Queue should contain the sentinel (oldest event dropped)
        item = await asyncio.wait_for(sub.queue.get(), timeout=1.0)
    assert item is None


# ---------------------------------------------------------------------------
# unsubscribe — context manager cleanup
# ---------------------------------------------------------------------------


async def test_context_exit_removes_subscription() -> None:
    bus = EventBus()
    async with bus.watch("w1") as _sub:
        assert bus.subscriber_count("w1") == 1
    assert bus.subscriber_count("w1") == 0


async def test_events_not_delivered_after_context_exit() -> None:
    bus = EventBus()
    async with bus.watch("w1") as sub:
        pass
    # After exit, enqueue should silently do nothing
    bus._enqueue("w1", {"seq": 1, "ts": 1.0, "type": "x", "data": {}})
    assert sub.queue.empty()


# ---------------------------------------------------------------------------
# subscriber_count
# ---------------------------------------------------------------------------


async def test_subscriber_count_tracks_correctly() -> None:
    bus = EventBus()
    assert bus.subscriber_count("w1") == 0
    async with bus.watch("w1") as _s1:
        assert bus.subscriber_count("w1") == 1
        async with bus.watch("w1") as _s2:
            assert bus.subscriber_count("w1") == 2
        assert bus.subscriber_count("w1") == 1
    assert bus.subscriber_count("w1") == 0


async def test_watch_rejects_patterns_over_configured_length() -> None:
    bus = EventBus(max_pattern_length=8)
    with pytest.raises(ValueError, match="longer than 8 characters"):
        async with bus.watch("w1", pattern="a" * 9):
            pass


async def test_pattern_filter_bounds_screen_text_before_matching() -> None:
    bus = EventBus(max_match_input_chars=8)
    event = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {"screen": "abcdefghZ"}}
    async with bus.watch("w1", pattern="Z") as sub:
        bus._enqueue("w1", event)
    assert sub.queue.empty()


# ---------------------------------------------------------------------------
# watch: multiple workers isolated
# ---------------------------------------------------------------------------


async def test_workers_isolated() -> None:
    bus = EventBus()
    event_w1 = {"seq": 1, "ts": 1.0, "type": "snapshot", "data": {}}
    event_w2 = {"seq": 2, "ts": 1.0, "type": "snapshot", "data": {}}
    async with bus.watch("w1") as sub1, bus.watch("w2") as sub2:
        bus._enqueue("w1", event_w1)
        bus._enqueue("w2", event_w2)
        item1 = await asyncio.wait_for(sub1.queue.get(), timeout=1.0)
        item2 = await asyncio.wait_for(sub2.queue.get(), timeout=1.0)
    assert item1["worker_id"] == "w1"
    assert item2["worker_id"] == "w2"
    assert sub1.queue.empty()
    assert sub2.queue.empty()
