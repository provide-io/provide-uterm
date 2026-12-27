#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""EventBus: real-time event fanout for TermHub.

Pure asyncio, zero framework dependencies.  Wired into :meth:`TermHub.append_event`
to deliver events to subscribers without blocking the broadcast hot path.

Usage::

    bus = EventBus()
    hub = TermHub(..., event_bus=bus)

    async with bus.watch("worker-1", event_types=["snapshot"]) as sub:
        deadline = asyncio.get_event_loop().time() + 10
        while True:
            remaining = deadline - asyncio.get_event_loop().time()
            if remaining <= 0:
                break
            try:
                event = await asyncio.wait_for(sub.queue.get(), timeout=remaining)
            except TimeoutError:
                break
            if event is None:   # worker disconnected sentinel
                break
            process(event)
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import uuid
from collections import deque
from copy import deepcopy
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import re
    from collections.abc import AsyncGenerator, Callable

from provide.telemetry import get_logger
from provide.uterm.server._patterns import MAX_SEARCHED_CHARS, compile_bounded
from provide.uterm.server.bridge.hub.refusals import TooManyWatchersError

logger = get_logger(__name__)

DEFAULT_MAX_PATTERN_LENGTH = 256
DEFAULT_MAX_QUEUE_BYTES = 1024 * 1024


def _serialized_bytes(item: dict[str, Any] | None) -> int:
    if item is None:
        return 0
    return len(json.dumps(item, ensure_ascii=False, separators=(",", ":"), default=str).encode("utf-8"))


class _ByteBoundedQueue(asyncio.Queue[dict[str, Any] | None]):
    """Async queue that reports the UTF-8 JSON bytes currently retained."""

    def __init__(self, maxsize: int) -> None:
        super().__init__(maxsize=maxsize)
        self.queued_bytes = 0
        self._item_bytes: deque[int] = deque()
        self._next_item_bytes: int | None = None

    def put_nowait_weighted(self, item: dict[str, Any], item_bytes: int) -> None:
        """Enqueue an item whose serialized size was already calculated."""
        self._next_item_bytes = item_bytes
        try:
            super().put_nowait(item)
        finally:
            self._next_item_bytes = None

    def _put(self, item: dict[str, Any] | None) -> None:
        super()._put(item)
        item_bytes = self._next_item_bytes
        if item_bytes is None:
            item_bytes = _serialized_bytes(item)
        self._item_bytes.append(item_bytes)
        self.queued_bytes += item_bytes

    def _get(self) -> dict[str, Any] | None:
        item = super()._get()
        self.queued_bytes -= self._item_bytes.popleft()
        return item


@dataclass
class _Subscription:
    sub_id: str
    worker_id: str
    queue: asyncio.Queue[dict[str, Any] | None]  # None = worker-disconnected sentinel
    event_types: frozenset[str] | None  # None = accept all types
    pattern: re.Pattern[str] | None  # None = no text filter
    beyond_worker: bool = False  # stays when the worker goes, for the next one
    max_queue_bytes: int = DEFAULT_MAX_QUEUE_BYTES
    dropped: int = field(default=0)

    @property
    def queued_bytes(self) -> int:
        """UTF-8 JSON bytes currently retained by this subscription."""
        tracked = getattr(self.queue, "queued_bytes", None)
        if tracked is not None:
            return int(tracked)
        total = 0
        # asyncio.Queue._queue is a CPython private deque that typeshed does not declare.
        for item in self.queue._queue:  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            total += _serialized_bytes(item)
        return total


class EventBus:
    """Fanout layer for TermHub events.

    Subscribers open a context via :meth:`watch`; the hub calls :meth:`_enqueue`
    from inside :meth:`~TermHub.append_event` (outside the hub lock) to deliver
    events synchronously via ``put_nowait``.  When a worker disconnects, the hub
    calls :meth:`close_worker` to push a ``None`` sentinel and release all
    subscriber queues for that worker.

    Args:
        max_queue_depth: Maximum events buffered per subscriber before the oldest
            is dropped to make room for new ones.  Higher values reduce drops for
            slow consumers at the cost of more memory.
        default_max_queue_bytes: Default UTF-8 JSON byte budget for each
            subscription. Individual watchers may request a stricter cap.
    """

    def __init__(
        self,
        max_queue_depth: int = 500,
        max_subscribers_per_worker: int = 100,
        *,
        default_max_queue_bytes: int = DEFAULT_MAX_QUEUE_BYTES,
        max_pattern_length: int = DEFAULT_MAX_PATTERN_LENGTH,
        max_match_input_chars: int = MAX_SEARCHED_CHARS,
        on_metric: Callable[[str, int], None] | None = None,
    ) -> None:
        self._max_queue_depth = max(1, int(max_queue_depth))
        self._max_subscribers_per_worker = max(1, int(max_subscribers_per_worker))
        self._default_max_queue_bytes = max(1, int(default_max_queue_bytes))
        self._max_pattern_length = max(1, int(max_pattern_length))
        self._max_match_input_chars = max(1, int(max_match_input_chars))
        self._on_metric = on_metric
        self._closed = False
        # worker_id -> list of active subscriptions
        self._subs: dict[str, list[_Subscription]] = {}

    # ------------------------------------------------------------------
    # Hot path — called outside hub lock, must never block
    # ------------------------------------------------------------------

    def _enqueue(self, worker_id: str, event: dict[str, Any]) -> None:
        """Deliver *event* to all subscribers for *worker_id*.

        Called synchronously from :meth:`TermHub.append_event` after the hub
        lock is released.  Uses ``put_nowait`` exclusively — never blocks.
        Any internal error is caught and logged so it never propagates into
        the append_event call site.
        """
        if self._closed:
            return
        try:
            targets = list(self._subs.get(worker_id, []))
            fitted_by_cap: dict[int, tuple[dict[str, Any], int] | None] = {}
            for sub in targets:
                self._deliver(sub, worker_id, event, fitted_by_cap=fitted_by_cap)
        except Exception as exc:
            logger.warning("event_bus_enqueue_error worker_id=%s error=%s", worker_id, type(exc).__name__)

    def _deliver(
        self,
        sub: _Subscription,
        worker_id: str,
        event: dict[str, Any],
        *,
        fitted_by_cap: dict[int, tuple[dict[str, Any], int] | None] | None = None,
    ) -> None:
        """Filter and enqueue *event* to a single subscription."""
        if sub.event_types is not None and event.get("type") not in sub.event_types:
            return
        if sub.pattern is not None and not screen_matches(event, sub.pattern, self._max_match_input_chars):
            return
        if fitted_by_cap is None:
            fitted = _fit_item_to_bytes({"worker_id": worker_id, **event}, sub.max_queue_bytes)
        else:
            if sub.max_queue_bytes not in fitted_by_cap:
                fitted_by_cap[sub.max_queue_bytes] = _fit_item_to_bytes(
                    {"worker_id": worker_id, **event},
                    sub.max_queue_bytes,
                )
            fitted = fitted_by_cap[sub.max_queue_bytes]
        if fitted is None:
            self._record_drop(sub)
            return
        fitted_item, item_bytes = fitted
        item = deepcopy(fitted_item) if fitted_by_cap is not None else fitted_item
        while sub.queue.full() or sub.queued_bytes + item_bytes > sub.max_queue_bytes:
            try:
                sub.queue.get_nowait()
            except asyncio.QueueEmpty:  # pragma: no cover - defensive race guard
                break
            self._record_drop(sub)
        with contextlib.suppress(asyncio.QueueFull):
            if isinstance(sub.queue, _ByteBoundedQueue):
                sub.queue.put_nowait_weighted(item, item_bytes)
            else:
                sub.queue.put_nowait(item)

    def _record_drop(self, sub: _Subscription) -> None:
        sub.dropped += 1
        self._on_metric and self._on_metric("event_bus_subscriber_drop_total", 1)

    # ------------------------------------------------------------------
    # Worker disconnect — called when a worker WS is torn down
    # ------------------------------------------------------------------

    def close_worker(self, worker_id: str) -> None:
        """Signal end-of-stream to all subscribers for *worker_id*.

        Puts a ``None`` sentinel into every active subscription queue and
        removes the subscriptions, but for those that asked to stay
        ``beyond_worker``.  After this call, new subscriptions for *worker_id*
        are still accepted (for the next worker connection).
        """
        subs = self._subs.pop(worker_id, [])
        staying = [sub for sub in subs if sub.beyond_worker]
        if staying:
            self._subs[worker_id] = staying
        for sub in subs:
            if not sub.beyond_worker:
                self._put_sentinel(sub)

    def close(self) -> None:
        """Synchronously wake and remove every active subscription.

        Closure is idempotent. A closed bus never accepts later delivery, so
        replacing a hub bus cannot leak events across configuration generations.
        """
        if self._closed:
            return
        self._closed = True
        subs = [sub for worker_subs in self._subs.values() for sub in worker_subs]
        self._subs.clear()
        for sub in subs:
            self._put_sentinel(sub)

    def _put_sentinel(self, sub: _Subscription) -> None:
        """Put None into *sub*'s queue, dropping oldest if full.

        The sentinel MUST be delivered — a missing sentinel leaves subscribers
        hanging forever.  If normal drop-oldest fails, the queue is cleared.
        """
        try:
            sub.queue.put_nowait(None)
        except asyncio.QueueFull:
            with contextlib.suppress(asyncio.QueueEmpty):  # pragma: no cover — race guard
                sub.queue.get_nowait()
            self._record_drop(sub)
            try:
                sub.queue.put_nowait(None)
            except asyncio.QueueFull:
                # Clear queue entirely to guarantee sentinel delivery
                while not sub.queue.empty():
                    with contextlib.suppress(asyncio.QueueEmpty):
                        sub.queue.get_nowait()
                sub.queue.put_nowait(None)
                logger.warning("event_bus_sentinel_forced worker_id=%s sub_id=%s", sub.worker_id, sub.sub_id)

    # ------------------------------------------------------------------
    # Subscription management
    # ------------------------------------------------------------------

    def require_room(self, worker_id: str) -> None:
        """Raise :class:`TooManyWatchersError` when *worker_id* is watched by as many as may."""
        if len(self._subs.get(worker_id, [])) >= self._max_subscribers_per_worker:
            raise TooManyWatchersError(
                f"EventBus: max subscribers ({self._max_subscribers_per_worker}) reached for worker {worker_id!r}"
            )

    @contextlib.asynccontextmanager
    async def watch(
        self,
        worker_id: str,
        *,
        event_types: list[str] | None = None,
        pattern: str | None = None,
        max_queue_bytes: int | None = None,
        beyond_worker: bool = False,
    ) -> AsyncGenerator[_Subscription]:
        """Context manager that yields a :class:`_Subscription` for *worker_id*.

        The subscription is registered on enter and automatically removed on
        exit — even if the caller raises or is cancelled.

        Args:
            worker_id: Worker session to subscribe to.
            event_types: If given, only events whose ``"type"`` is in this list
                are delivered.  Pass ``None`` to receive all event types.
            pattern: If given, only ``snapshot`` events whose ``data.screen``
                matches this regex are delivered.  Pass ``None`` to skip text
                filtering.
            max_queue_bytes: Maximum UTF-8 JSON bytes retained by this
                subscription. Defaults to 1 MiB. When full, oldest events are
                dropped and oversized terminal text keeps its newest suffix.
            beyond_worker: Stay subscribed when the worker disconnects, for the
                events of the next one under the id.

        Yields:
            A :class:`_Subscription` whose ``queue`` the caller drains with
            ``await asyncio.wait_for(sub.queue.get(), timeout=...)``.
            A ``None`` item signals worker disconnect, or with *beyond_worker*
            the end of the bus.
        """
        sub = self.subscribe(
            worker_id,
            event_types=event_types,
            pattern=pattern,
            max_queue_bytes=max_queue_bytes,
            beyond_worker=beyond_worker,
        )
        try:
            yield sub
        finally:
            self.unsubscribe(sub)

    def subscribe(
        self,
        worker_id: str,
        *,
        event_types: list[str] | None = None,
        pattern: str | None = None,
        max_queue_bytes: int | None = None,
        beyond_worker: bool = False,
    ) -> _Subscription:
        """Watch *worker_id* from now on, as :meth:`watch` does, until :meth:`unsubscribe`."""
        self.require_room(worker_id)
        compiled = None if pattern is None else compile_bounded(pattern, self._max_pattern_length)
        sub = _Subscription(
            sub_id=uuid.uuid4().hex,
            worker_id=worker_id,
            queue=_ByteBoundedQueue(maxsize=self._max_queue_depth),
            event_types=frozenset(event_types) if event_types is not None else None,
            pattern=compiled,
            max_queue_bytes=max(
                1,
                int(self._default_max_queue_bytes if max_queue_bytes is None else max_queue_bytes),
            ),
            beyond_worker=beyond_worker,
        )
        if self._closed:
            self._put_sentinel(sub)
        else:
            self._subs.setdefault(worker_id, []).append(sub)
        return sub

    def unsubscribe(self, sub: _Subscription) -> None:
        """Remove *sub* from the registry (idempotent)."""
        worker_subs = self._subs.get(sub.worker_id)
        if worker_subs is None:
            return
        remaining = [s for s in worker_subs if s.sub_id != sub.sub_id]
        if remaining:
            self._subs[sub.worker_id] = remaining
        else:
            self._subs.pop(sub.worker_id, None)

    # ------------------------------------------------------------------
    # Introspection
    # ------------------------------------------------------------------

    def subscriber_count(self, worker_id: str) -> int:
        """Return the number of active subscriptions for *worker_id*."""
        return len(self._subs.get(worker_id, []))


def _fit_item_to_bytes(item: dict[str, Any], max_bytes: int) -> tuple[dict[str, Any], int] | None:
    """Return a bounded copy, preserving the newest useful terminal text."""
    item_bytes = _serialized_bytes(item)
    if item_bytes <= max_bytes:
        return deepcopy(item), item_bytes

    fitted = deepcopy(item)
    data = fitted.get("data")
    if not isinstance(data, dict):
        return None
    event_type = fitted.get("type")
    field = "data" if event_type == "term" else "screen" if event_type == "snapshot" else "formatted"
    text = data.get(field)
    if not isinstance(text, str):
        return None
    if event_type == "snapshot" and "raw_tail" in data:
        data["raw_tail"] = ""

    encoded = text.encode("utf-8")
    low = 0
    high = min(len(encoded), max_bytes)
    best: tuple[dict[str, Any], int] | None = None
    while low <= high:
        keep = (low + high) // 2
        data[field] = encoded[-keep:].decode("utf-8", errors="ignore") if keep else ""
        candidate_bytes = _serialized_bytes(fitted)
        if candidate_bytes <= max_bytes:
            best = (deepcopy(fitted), candidate_bytes)
            low = keep + 1
        else:
            high = keep - 1
    return best


def screen_matches(event: dict[str, Any], pattern: re.Pattern[str], max_chars: int = MAX_SEARCHED_CHARS) -> bool:
    """Whether *pattern* occurs in the screen *event* carries; one without has an empty screen."""
    return pattern.search(str(event.get("data", {}).get("screen", ""))[:max_chars]) is not None
