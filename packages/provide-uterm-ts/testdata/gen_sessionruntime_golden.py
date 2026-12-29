#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Record what the reference's hosted session runtime reports, state by state.

The TypeScript port has to decide five things about a session's lifecycle, and
every one of them is the reference's decision rather than the port's:

* which names ``lifecycle_state`` may take at all;
* what a session that has never been started reports;
* what it reports between being asked to start and being up;
* what it reports when the connector could not be built, or its program not be run;
* what it reports once its program or peer has ended, and after a recovery.

Guessing any of them is how ``paused`` — a name that appears nowhere in
``bridge/contracts.py`` — ended up in the port's own type. So the answers are
taken from the reference by running it: a real
:class:`~provide.uterm.server.runtime.HostedSessionRuntime` is driven through
each transition and its ``status()`` is recorded.

Only the fields the runtime itself owns are kept. The rest of the status object
comes straight off the definition and is already held to the reference by
``serverhttp_golden``; recording it twice would only give it two places to
drift from.

The failure case needs no network. ``connector_type`` is a name nothing has
registered, so ``build_connector`` refuses before a socket is opened — which
makes it the one failure that is the same on every machine, and therefore the
one worth committing.

# uv-package: provide-uterm-platform

Regenerate from the repository root::

    uv run --package provide-uterm-platform python packages/provide-uterm-ts/testdata/gen_sessionruntime_golden.py
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any, get_args
from unittest.mock import AsyncMock, patch

from websockets.exceptions import ConnectionClosedError
from websockets.frames import Close

from provide.uterm.bridge.contracts import WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON, SessionLifecycle
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.runtime import HostedSessionRuntime

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

OUT = Path(__file__).with_name("sessionruntime_golden.json")

# The fields ``HostedSessionRuntime`` decides for itself. Everything else on a
# status is copied from the definition.
RUNTIME_FIELDS = ("lifecycle_state", "connected", "stopped_at", "last_error")

# How long to wait for the runtime's own task to finish before giving up. The
# failing path never touches the network, so this is generous by a wide margin
# and exists only so a broken reference fails the generator instead of hanging
# it.
TASK_TIMEOUT_S = 10.0


def _runtime(connector_type: str, **config: str) -> HostedSessionRuntime:
    """A runtime over one session, with nothing optional attached."""
    definition = SessionDefinition.model_validate(
        {
            "session_id": "probe",
            "display_name": "Probe",
            "connector_type": connector_type,
            "connector_config": config,
            "input_mode": "open",
            "auto_start": True,
            "tags": ["probe"],
            "visibility": "public",
        }
    )
    return HostedSessionRuntime(
        definition,
        # Never dialled: the recorded paths stop before the worker link.
        public_base_url="http://127.0.0.1:1",
        recording=RecordingConfig.model_validate({"directory": tempfile.mkdtemp()}),
    )


def _observed(runtime: HostedSessionRuntime) -> dict[str, Any]:
    """The runtime-owned fields of a status, as the wire would carry them."""
    status = runtime.status().model_dump(mode="python")
    observed = {field: status[field] for field in RUNTIME_FIELDS}
    # The instant a session stopped is a clock reading, so only whether it was
    # written down can be committed.
    observed["stopped_at_set"] = observed.pop("stopped_at") is not None
    return observed


class _Upstream:
    """A connector that is up until the first poll, unless it *stays*."""

    def __init__(self, *, stays: bool) -> None:
        self._stays = stays
        self._up = True

    def is_connected(self) -> bool:
        return self._up

    async def poll_messages(self) -> list[dict[str, Any]]:
        self._up = self._stays
        await asyncio.sleep(0)
        return []

    async def set_mode(self, _mode: str) -> list[dict[str, Any]]:
        return []

    async def get_snapshot(self) -> dict[str, Any]:
        return {"type": "snapshot", "screen": ""}

    async def stop(self) -> None:
        self._up = False


@contextlib.asynccontextmanager
async def _hub(closes: Exception | None = None) -> AsyncIterator[Any]:
    """The hub's end of a worker's connection: it takes everything, and says nothing or *closes*."""
    recv = AsyncMock(side_effect=closes) if closes else asyncio.Event().wait
    yield SimpleNamespace(send=AsyncMock(), recv=recv)


async def _over(*, stays: bool, ends: bool, connects: list[Any]) -> tuple[HostedSessionRuntime, list[dict[str, Any]]]:
    """Run a session until its task ends or it is up, seen at every connection to the hub."""
    runtime = _runtime("shell")
    seen = []

    def connect(*_args: Any, **_kwargs: Any) -> Any:
        seen.append(_observed(runtime))
        answer = connects.pop(0)
        if isinstance(answer, ConnectionClosedError):
            return _hub(answer)
        if isinstance(answer, Exception):
            raise answer
        return _hub()

    with (
        patch.object(runtime, "_start_connector", AsyncMock(return_value=_Upstream(stays=stays))),
        patch("websockets.connect", connect),
    ):
        await runtime.start()
        assert runtime._task is not None
        async with asyncio.timeout(TASK_TIMEOUT_S):
            while not runtime._task.done() and (connects or runtime.status().lifecycle_state != "running"):
                await asyncio.sleep(0)
            if ends:
                await runtime._task
    return runtime, seen


async def _collect() -> dict[str, Any]:
    supported = _runtime("shell")
    initial = _observed(supported)

    await supported.start()
    # Read before yielding to the loop: ``start`` sets the state itself and
    # hands the rest to a task, so this is the state a request arriving in
    # between would be answered with.
    starting = _observed(supported)

    # Asking a starting session to start again must change nothing — the
    # reference returns early on a task that is still running.
    await supported.start()
    restarted = _observed(supported)

    await supported.stop()
    stopped = _observed(supported)

    failing = _runtime("no-such-connector")
    await failing.start()
    await asyncio.wait_for(failing._task, TASK_TIMEOUT_S)
    failed = _observed(failing)

    # A program that cannot be run cannot be run the next time either, and the
    # session says why. One that is not there, and one that is no program.
    # Imported here: from now on a name that is no connector's is refused before
    # there is a session.
    import provide.uterm.pty.connector  # noqa: F401  # registers "pty"

    cannot_run = []
    for command in ("/nonexistent/program", "/etc/hosts"):
        unrun = _runtime("pty", command=command)
        await unrun.start()
        await asyncio.wait_for(unrun._task, TASK_TIMEOUT_S)
        cannot_run.append({"command": command, **_observed(unrun)})

    # The program or the peer is gone: the session is over, and what it ran is
    # not run again. A hub that was away takes its error with it.
    ended, _ = await _over(stays=False, ends=True, connects=[None])
    recovered, connections = await _over(stays=True, ends=False, connects=[OSError("the hub is away"), None])
    up_again = _observed(recovered)
    await recovered.stop()
    # One that a later worker of its id replaced does not come back; one that
    # the hub closed for any other reason does.
    close = Close(WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON)
    replaced, _ = await _over(
        stays=True, ends=True, connects=[ConnectionClosedError(close, close, rcvd_then_sent=True)]
    )
    close = Close(1011, "")
    closed, comes_back = await _over(
        stays=True, ends=False, connects=[ConnectionClosedError(close, close, rcvd_then_sent=True), None]
    )
    assert len(comes_back) == 2
    await closed.stop()

    return {
        "generator": "packages/provide-uterm-ts/testdata/gen_sessionruntime_golden.py",
        "lifecycles": list(get_args(SessionLifecycle)),
        "initial": initial,
        "starting": starting,
        "started_twice": restarted,
        "stopped": stopped,
        "unsupported_connector": failed,
        "cannot_run": cannot_run,
        "upstream_ended": _observed(ended),
        "reconnecting": connections[1],
        "recovered": up_again,
        "replaced_close_code": WORKER_REPLACED_CLOSE_CODE,
        "replaced": _observed(replaced),
    }


def main() -> None:
    corpus = asyncio.run(_collect())
    OUT.write_text(json.dumps(corpus, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
