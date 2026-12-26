#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""WorkerRegistry: in-memory registry of attached workers.

Owns the lifecycle of :class:`WorkerTermState` instances keyed by
``worker_id``. This class is intentionally a thin wrapper around a
``dict`` — its purpose is to give the worker map a *name* that other
hub services and callers reference as ``hub.registry._workers`` (the
former ``TermHub._workers`` back-compat shim has since been removed).

Lock semantics are unchanged from the pre-refactor design: lock-free
reads remain safe because CPython dict reads are atomic, and mutations
are coordinated by callers via :attr:`TermHub._lock`. The registry
itself takes no locks.
"""

from __future__ import annotations

from contextlib import contextmanager
from typing import TYPE_CHECKING

from provide.telemetry import get_logger

if TYPE_CHECKING:
    from collections.abc import Callable, Generator, Iterator

    from provide.uterm.server.bridge.models import WorkerTermState

logger = get_logger(__name__)


def close_console(state: WorkerTermState) -> None:
    """Close the graphical console attached to *state*, if there is one, and let go of it.

    The server holds a connection to it, and a thread that reads from it.
    """
    close = getattr(state.graphical_session, "close", None)
    state.graphical_session = None
    if callable(close):
        try:
            close()
        except Exception:
            logger.debug("graphical_console_close_failed", exc_info=True)


class WorkerRegistry:
    """In-memory registry of attached workers, keyed by ``worker_id``.

    The underlying ``dict`` is exposed as :attr:`_workers` (reached as
    ``hub.registry._workers``) so callers can use mapping operations
    (``setdefault``, ``items``, ``values``, indexed access, ``del``)
    directly. New code should prefer the explicit methods
    (:meth:`get`, :meth:`put`, :meth:`pop`, :meth:`contains`,
    :meth:`all`, :meth:`items`).
    """

    __slots__ = ("_ends", "_workers")

    def __init__(self) -> None:
        self._workers: dict[str, WorkerTermState] = {}
        self._ends: dict[str, list[Callable[[], None]]] = {}

    # -- Explicit accessors (preferred for new code) -----------------------

    def get(self, worker_id: str) -> WorkerTermState | None:
        """Return the state for *worker_id* or ``None`` if unknown."""
        return self._workers.get(worker_id)

    def require(self, worker_id: str) -> WorkerTermState:
        """Return the state for *worker_id* or raise ``KeyError``."""
        st = self._workers.get(worker_id)
        if st is None:
            raise KeyError(worker_id)
        return st

    def put(self, worker_id: str, state: WorkerTermState) -> None:
        """Insert or replace the state for *worker_id*."""
        self._workers[worker_id] = state

    def setdefault(self, worker_id: str, state: WorkerTermState) -> WorkerTermState:
        """Return the existing state for *worker_id*, or insert *state* and return it."""
        return self._workers.setdefault(worker_id, state)

    def pop(self, worker_id: str) -> WorkerTermState | None:
        """Remove and return the state for *worker_id*, or ``None`` if absent. Its console is closed."""
        state = self._workers.pop(worker_id, None)
        if state is not None:
            close_console(state)
        return state

    def discard(self, worker_id: str) -> bool:
        """Remove *worker_id* if present; return True if removed."""
        return self.pop(worker_id) is not None

    # -- The end of a session ----------------------------------------------

    @contextmanager
    def until_session_ends(self, worker_id: str, end: Callable[[], None]) -> Generator[None]:
        """Call *end* if the session of *worker_id* is deleted in the meantime."""
        ends = self._ends.setdefault(worker_id, [])
        ends.append(end)
        try:
            yield
        finally:
            ends.remove(end)
            if not ends:
                del self._ends[worker_id]

    def end_session(self, worker_id: str) -> None:
        """Close the graphical consoles of a session that is no more.

        The state stays for as long as somebody is at the terminal, and the next
        session under the id takes it over; the console it must not take over.
        """
        state = self._workers.get(worker_id)
        if state is not None:
            close_console(state)
        for end in list(self._ends.get(worker_id, ())):
            end()

    def contains(self, worker_id: str) -> bool:
        """Return True if *worker_id* is registered."""
        return worker_id in self._workers

    def all(self) -> list[WorkerTermState]:
        """Return a snapshot list of all registered worker states."""
        return list(self._workers.values())

    def keys(self) -> list[str]:
        """Return a snapshot list of all registered worker ids."""
        return list(self._workers.keys())

    def items(self) -> list[tuple[str, WorkerTermState]]:
        """Return a snapshot list of (worker_id, state) tuples."""
        return list(self._workers.items())

    # -- Dunder convenience ------------------------------------------------

    def __len__(self) -> int:
        return len(self._workers)

    def __iter__(self) -> Iterator[str]:
        return iter(self._workers)

    def __contains__(self, worker_id: object) -> bool:
        return worker_id in self._workers


__all__ = ["WorkerRegistry"]
