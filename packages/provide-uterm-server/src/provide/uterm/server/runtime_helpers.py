#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Stateless helpers for the hosted session runtime.

These module-level functions carry no per-session instance state; they are
factored out of ``runtime.py`` so that file stays under 500 LOC. The public
import surface is unchanged — ``runtime`` re-exports every name below.
"""

from __future__ import annotations

import asyncio
import contextlib
import re
from typing import TYPE_CHECKING, Any, Literal

from provide.uterm.bridge.contracts import WORKER_REPLACED_CLOSE_CODE
from provide.uterm.control_channel import encode_control_frame, encode_terminal_data
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.bridge.hub.redaction import StreamRedactor
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.annotation import Annotation


def _encode_runtime_frame(msg: dict[str, Any]) -> str:
    if str(msg.get("type") or "") == "term":
        return encode_terminal_data(str(msg.get("data") or ""))
    return encode_control_frame(msg)


def answer_to(question: dict[str, Any], screen: dict[str, Any]) -> dict[str, Any]:
    """*screen* as the answer to *question*: with its id, if it has one."""
    req_id = question.get("req_id")
    return screen if req_id is None else {**screen, "req_id": req_id}


_PASSWORD = re.compile(r"(?i)password|passphrase")


def asks_for_password(screen: str) -> bool:
    """Whether *screen*, without its escape sequences, ends with a prompt for a password."""
    last_line = screen.rstrip().rpartition("\n")[2]
    return last_line.endswith(":") and _PASSWORD.search(last_line) is not None


# Bound on each per-recording set of read-path annotation keys (see
# HostedSessionRuntime._read_annotation_keys / _snapshot_only_keys). Past it the
# set is cleared and starts over: simple, and the worst case is one repeated (or,
# for the snapshot-only set, one extra) annotation more than 1024 distinct
# read-path matches after the first.
_MAX_READ_ANNOTATION_KEYS = 1024


def _add_bounded(keys: set[str], key: str) -> None:
    """Add *key* to *keys*, first clearing the set when it holds _MAX_READ_ANNOTATION_KEYS."""
    if len(keys) >= _MAX_READ_ANNOTATION_KEYS:
        keys.clear()
    keys.add(key)


def _read_annotation_key(annotation: Annotation) -> str:
    """Identity of a read-path annotation for stream/snapshot dedupe.

    ``annotation.match_key`` as set by the detector:
    ``sha256(rule_id + "\\x00" + full matched text)``, lowercase hex
    (``provide.uterm.annotation.annotation_match_key``). It names the rule AND
    the exact text matched -- so two different AWS keys, which share a label and
    a description (credential rules never embed the match), are two keys -- and
    it is a digest, so the dedupe sets never hold a raw secret. It is not part of
    the recorded annotation (``Annotation.to_dict`` omits it).

    It is "" for an annotation the detector did not build. An EMPTY key is never
    deduped: the runtime records that annotation and adds it to neither set
    (otherwise every such annotation would collapse into one key).
    """

    return annotation.match_key


def _build_server_redactor() -> Callable[[str], str]:
    """The server-default ruleset, as the hub's event ring applies it."""
    return StreamRedactor(default_rules()).redact


def _build_recording_redactor(enabled: bool) -> Callable[[str], str] | None:
    if not enabled:
        return None
    return _build_server_redactor()


# Outcome of one ``_run_one_attempt`` failure — drives whether the outer
# loop retries with backoff, gives up immediately, or treats the attempt
# as successful (cancelled).
RunOutcome = Literal["cancelled", "permanent", "replaced", "retry"]


def _classify_run_error(exc: BaseException) -> RunOutcome:
    """Classify an exception from ``_run_one_attempt`` for retry policy.

    - ``cancelled`` — caller initiated shutdown; break the loop cleanly.
    - ``permanent`` — ``ValueError`` (config error) or HTTP 4xx auth/path
      failure. No backoff will recover; break.
    - ``replaced`` — another worker of this id took over; coming back would
      displace it, and it this one, for ever.
    - ``retry`` — everything else; sleep on backoff and try again.
    """
    if isinstance(exc, asyncio.CancelledError):
        return "cancelled"
    if isinstance(exc, ValueError):
        return "permanent"
    status = getattr(exc, "status_code", None) or getattr(getattr(exc, "response", None), "status_code", None)
    if status in (401, 403, 404):
        return "permanent"
    if getattr(getattr(exc, "rcvd", None), "code", None) == WORKER_REPLACED_CLOSE_CODE:
        return "replaced"
    return "retry"


async def _cancel_and_wait(tasks: set[asyncio.Task[object]]) -> None:
    for task in tasks:
        task.cancel()
    if tasks:
        await asyncio.gather(*tasks, return_exceptions=True)


async def _await_task_completion(task: asyncio.Task[None]) -> None:
    with contextlib.suppress(asyncio.CancelledError):
        await task


def settled_screen_due(
    now: float, *, pending_since: float | None, last_output_at: float, last_taken_at: float, interval: float
) -> bool:
    """Whether a screen is owed: output is waiting, it has paused or waited an interval, and the last is an interval old.

    The recording's settle trigger, shared by every sink that takes the
    session's screen as it changes. A repaint arrives as many chunks, and a
    screen for each would be a record of halves, so a screen is taken once
    output pauses for ``RECORDED_SCREEN_SETTLE_S``; output that never pauses is
    taken once an interval.
    """
    if pending_since is None or now - last_taken_at < interval:
        return False
    quiet = now - last_output_at >= TerminalDefaults.RECORDED_SCREEN_SETTLE_S
    return quiet or now - pending_since >= interval
