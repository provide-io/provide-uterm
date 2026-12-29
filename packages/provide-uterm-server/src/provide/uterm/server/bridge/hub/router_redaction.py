#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Frame-field redaction helpers for the message router.

Pure, stateless helpers extracted from
:mod:`provide.uterm.server.bridge.hub.router_impl`. They take a
:class:`StreamRedactor` and return redacted copies of wire frames /
nested payloads; they never mutate their inputs and have no dependency
on :class:`MessageRouter` or the hub. ``router_impl`` re-exports
:func:`_redact_value` and :func:`_redact_frame_fields` so the public
``router_impl`` namespace (and the tests that import these from it) is
unchanged.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.uterm.redaction import redact_structure

if TYPE_CHECKING:
    from provide.uterm.server.bridge.hub.redaction import StreamRedactor


def _redact_value(value: Any, redactor: StreamRedactor) -> Any:
    """Redact string values inside nested dict/list/tuple structures.

    Delegates to :func:`provide.uterm.redaction.redact_structure`: strings are
    redacted, containers are rebuilt (dict keys kept, tuples become lists),
    other scalars pass through, and the input is never mutated. A container
    ``provide.uterm.redaction.REDACT_MAX_DEPTH`` levels down is replaced by
    :data:`provide.uterm.redaction.DEPTH_LIMIT_MARKER` -- it used to be
    returned verbatim, which shipped any secret nested below the cap
    unredacted. Key-aware masking is off here: broadcast frames keep their
    field values for the viewers they are scoped to.
    """
    return redact_structure(value, redactor.redact)


def _redact_frame_fields(msg: dict[str, Any], redactor: StreamRedactor) -> dict[str, Any]:
    """Return a copy of *msg* with its terminal-content string fields redacted.

    Applies role-scoped redaction to the content-bearing fields of term,
    snapshot, and analysis frames; other frame types are returned unchanged.
    """
    mtype = msg.get("type")
    if mtype == "term":
        return {**msg, "data": redactor.redact(str(msg.get("data", "")))}
    if mtype == "snapshot":
        out = dict(msg)
        out["screen"] = redactor.redact(str(msg.get("screen", "")))
        raw_tail = msg.get("raw_tail")
        if isinstance(raw_tail, str):
            out["raw_tail"] = redactor.redact(raw_tail)
        # prompt_detected is a dict that can carry the matched prompt text
        # (which may include secrets); redact its nested string values. None /
        # absent stays as-is (_redact_value returns scalars unchanged).
        if "prompt_detected" in out:
            out["prompt_detected"] = _redact_value(out["prompt_detected"], redactor)
        return out
    if mtype == "analysis":
        out = dict(msg)
        out["formatted"] = redactor.redact(str(msg.get("formatted", "")))
        raw = msg.get("raw")
        if isinstance(raw, str):
            out["raw"] = redactor.redact(raw)
        elif isinstance(raw, (dict, list)):
            # A structured raw was previously shipped verbatim; redact nested
            # string values so secrets inside dict/list raw don't egress.
            out["raw"] = _redact_value(raw, redactor)
        return out
    return msg


# Events that carry what the terminal showed, or somebody's words about it.
CONTENT_EVENT_TYPES = frozenset({"term", "snapshot", "analysis", "annotation"})


def redact_event(event: dict[str, Any], redactor: StreamRedactor) -> dict[str, Any]:
    """Return *event* with its content redacted, as the frame it records would be.

    An ``annotation`` has no fixed content field, so every string in it is.
    Other event types carry no terminal content and are returned unchanged.
    """
    kind = event["type"]
    if kind not in CONTENT_EVENT_TYPES:
        return event
    data = event["data"]
    if kind == "annotation":
        return {**event, "data": _redact_value(data, redactor)}
    redacted = _redact_frame_fields({**data, "type": kind}, redactor)
    return {**event, "data": {name: redacted[name] for name in redacted if name in data}}


# What waits for somebody's decision, and what became of it: for the people of
# the session, as the frames that say so are.
_EVENTS_OF_THE_PEOPLE = frozenset({"terminal.fanout.hold", "approval_resolved"})
# Where an event says who did it, and of which tenant.
_WHO = frozenset({"owner", "principal", "tenant_id"})


def without_people(event: dict[str, Any]) -> dict[str, Any] | None:
    """*event* for somebody who only watches the session: without who did it, or ``None`` if it is not for them."""
    if event["type"] in _EVENTS_OF_THE_PEOPLE:
        return None
    return {**event, "data": {name: value for name, value in event["data"].items() if name not in _WHO}}


__all__ = ["CONTENT_EVENT_TYPES", "_redact_frame_fields", "_redact_value", "redact_event", "without_people"]
