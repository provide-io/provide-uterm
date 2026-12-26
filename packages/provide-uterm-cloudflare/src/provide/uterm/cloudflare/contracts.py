from __future__ import annotations

import math
import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Literal, Protocol, cast

from provide.uterm.bridge.contracts import (
    Frame,
    FrameType,
    SessionStatusResponse,
)

if TYPE_CHECKING:
    from provide.uterm.cloudflare.do.ushell import SessionShell

    from provide.uterm.control_channel import (
        ControlChunk,
        ControlFrameDecoder,
        ControlFrameProtocolError,
        encode_control_frame,
        encode_terminal_data,
    )
else:
    try:
        from provide.uterm.control_channel import (
            ControlChunk,
            ControlFrameDecoder,
            ControlFrameProtocolError,
            encode_control_frame,
            encode_terminal_data,
        )
    except (ImportError, ModuleNotFoundError):  # pragma: no cover
        # Fallback for Cloudflare Durable Objects validation phase
        ControlChunk = Any
        ControlFrameDecoder = Any
        ControlFrameProtocolError = Exception

        def encode_control_frame(*_a: Any, **_k: Any) -> bytes:
            return b""

        def encode_terminal_data(*_a: Any, **_k: Any) -> bytes:
            return b""


if TYPE_CHECKING:
    from provide.uterm.cloudflare.auth.visitor import End, Visitor
    from provide.uterm.cloudflare.cf_types import CFWebSocket

# ---------------------------------------------------------------------------
# REST API response contracts
#
# These TypedDicts are the canonical schema for CF REST responses and must
# stay in sync with the FastAPI backend (provide-uterm SessionRuntimeStatus
# and hijack route responses).  Any field added to the FastAPI schema must
# also be added here, with an appropriate CF default documented inline.
# ---------------------------------------------------------------------------


class SessionStatusItem(SessionStatusResponse):
    """Shape of each item in GET /api/sessions.

    Mirrors ``provide-uterm`` ``SessionRuntimeStatus``/``SessionStatus`` (TS).
    CF-only fields: ``hijacked``.
    Metadata fields (display_name, connector_type, created_at, tags, visibility,
    owner) are loaded from KV on first contact and persisted to DO SQLite.
    """


class ProtocolError(ValueError):
    pass


@dataclass(slots=True)
class MessageLimits:
    max_ws_message_bytes: int = 1_048_576
    max_input_chars: int = 10_000


def _finite(value: Any) -> float | None:
    """*value* as a number, or ``None`` if it is none that JSON could say again."""
    try:
        number = float(value)
    except (TypeError, ValueError, OverflowError):
        return None
    return number if math.isfinite(number) else None


def _about_the_screen(value: dict[str, Any]) -> dict[str, Any]:
    """What a snapshot says besides the text, as far as it is given: the cursor, the size, the prompt, its question."""
    said = {name: value.get(name) for name in ("cursor", "prompt_detected") if isinstance(value.get(name), dict)}
    said |= {"req_id": value["req_id"]} if isinstance(value.get("req_id"), str) else {}
    sizes = {name: value.get(name) for name in ("cols", "rows")}
    return said | {name: size for name, size in sizes.items() if type(size) is int and size > 0}


def _normalize_frame(value: dict[str, Any], *, limits: MessageLimits) -> Frame:
    frame_type = value.get("type")
    if not isinstance(frame_type, str):
        raise ProtocolError("missing frame type")

    # ``frame_type`` is validated below against the closed ``FrameType`` literal
    # union; the cast keeps mypy from flagging the generic ``str`` form here.
    ts = _finite(value.get("ts"))
    normalized: Frame = {"type": cast("FrameType", frame_type), "ts": time.time() if ts is None else ts}

    if frame_type == "input":
        data = str(value.get("data", ""))
        if len(data) > limits.max_input_chars:
            raise ProtocolError("input too large")
        normalized["data"] = data
    elif frame_type == "snapshot":
        normalized["screen"] = str(value.get("screen", ""))
        cast("dict[str, Any]", normalized).update(_about_the_screen(value))
    elif frame_type == "term":
        normalized["data"] = str(value.get("data", ""))
    elif frame_type == "control":
        normalized["action"] = str(value.get("action", ""))
        normalized["owner"] = str(value.get("owner", "")) if value.get("owner") is not None else None
    elif frame_type == "analysis":
        normalized["formatted"] = str(value.get("formatted", ""))
    elif frame_type == "hijack_state":
        normalized["hijacked"] = bool(value.get("hijacked", False))
        normalized["owner"] = str(value.get("owner", "")) if value.get("owner") is not None else None
        normalized["lease_expires_at"] = _finite(value.get("lease_expires_at"))
    elif frame_type == "worker_hello":
        mode = value.get("input_mode")
        if mode in ("hijack", "open"):  # a tuple: a list is in no set
            normalized["mode"] = mode
        # Protocol range block ({min, max[, preferred]}) — preferred negotiation path.
        # Coerce min/max to ints so ws_routes can compare numerically.
        proto = value.get("protocol")
        if isinstance(proto, dict):
            block: dict[str, int] = {}
            for key in ("min", "max", "preferred"):
                if key in proto:
                    try:
                        block[key] = int(proto[key])
                    except (ValueError, TypeError):
                        # Drop a non-integer protocol bound rather than reject the whole frame.
                        pass
            if block:
                normalized["protocol"] = block
        # Legacy single-int field for older workers — kept for compat.
        if "protocol_version" in value:
            try:
                normalized["protocol_version"] = int(value["protocol_version"])
            except (ValueError, TypeError):
                # Drop a non-integer protocol_version rather than reject the whole frame.
                pass
    elif frame_type == "resume":
        normalized["token"] = str(value.get("token", ""))
    elif frame_type == "ack":
        # Browser → DO cumulative-bytes ACK for Tier-A backpressure. Coerce to a
        # non-negative int; a non-numeric value normalizes to 0 (never raises).
        raw_bytes = value.get("bytes")
        cast("dict[str, Any]", normalized)["bytes"] = raw_bytes if isinstance(raw_bytes, int) else 0
    elif frame_type in {
        "snapshot_req",
        "analyze_req",
        "error",
        "worker_connected",
        "worker_disconnected",
        "heartbeat",
        "ping",
        "hijack_request",
        "hijack_release",
        "hijack_step",
        "hello",
    }:
        pass
    elif frame_type in {
        # DeckMux presence messages — relayed verbatim between browsers.
        "presence_update",
        "presence_sync",
        "presence_leave",
        "queued_input",
        "control_request",
        # HTTP intercept commands — relayed browser→worker.
        "http_action",
        "http_intercept_toggle",
        "http_inspect_toggle",
    }:
        # Copy all non-type, non-ts fields through so the relay is lossless.
        # Cast to a plain dict to bypass TypedDict's literal-key requirement —
        # the relay is intentionally lossy on shape, not on values.
        relay = cast("dict[str, Any]", normalized)
        for k, v in value.items():
            if k not in ("type", "ts"):
                relay[k] = v
    else:
        raise ProtocolError(f"unsupported frame type: {frame_type}")

    return normalized


def parse_stream(
    raw: str,
    *,
    data_frame_type: Literal["input", "term"],
    limits: MessageLimits | None = None,
) -> list[Frame]:
    active_limits = limits or MessageLimits()
    if len(raw.encode("utf-8")) > active_limits.max_ws_message_bytes:
        raise ProtocolError("message too large")
    decoder = ControlFrameDecoder(max_control_payload_bytes=active_limits.max_ws_message_bytes)
    try:
        events = decoder.feed(raw)
        events.extend(decoder.finish())
    except ControlFrameProtocolError as exc:
        raise ProtocolError(str(exc)) from exc
    if not events:
        raise ProtocolError("empty frame")

    frames: list[Frame] = []
    for event in events:
        if isinstance(event, ControlChunk):
            frames.append(_normalize_frame(event.control, limits=active_limits))
        else:  # DataChunk
            frames.append(
                _normalize_frame(
                    {"type": data_frame_type, "data": event.data, "ts": time.time()},
                    limits=active_limits,
                )
            )
    return frames


def parse_frame(
    raw: str,
    *,
    data_frame_type: Literal["input", "term"] | None = None,
    limits: MessageLimits | None = None,
) -> Frame:
    if data_frame_type is None:
        frames = parse_stream(raw, data_frame_type="term", limits=limits)
        if len(frames) == 1 and frames[0].get("type") != "term":
            return frames[0]
        raise ProtocolError("data frame type required")
    frames = parse_stream(raw, data_frame_type=data_frame_type, limits=limits)
    if len(frames) != 1:
        raise ProtocolError("expected a single frame")
    return frames[0]


def frame_json(frame_type: FrameType, **kwargs: Any) -> str:
    payload = {"type": frame_type, "ts": time.time(), **kwargs}
    if frame_type in {"input", "term"}:
        return encode_terminal_data(str(payload.get("data", "")))
    return encode_control_frame(payload)


# ---------------------------------------------------------------------------
# Runtime Protocol
#
# Structural interface implemented by SessionRuntime (CF DO) and the mock
# _Runtime used in tests.  Using a Protocol avoids importing the concrete DO
# class into the route modules, which would create circular imports and bring
# heavy CF-specific dependencies into unit tests.
# ---------------------------------------------------------------------------


class RuntimeProtocol(Protocol):
    worker_ws: CFWebSocket | None
    worker_id: str
    input_mode: str
    lifecycle_state: str
    meta: dict[str, Any]
    hijack: Any  # HijackCoordinator
    config: Any  # CloudflareConfig
    store: Any  # SqliteStateStore
    last_snapshot: Any
    last_analysis: Any
    browser_hijack_owner: dict[str, str]
    browser_resume_tokens: dict[str, str]
    _runtime_incarnation: str
    _runtime_activation_seq: int
    _ushell: SessionShell | None
    _registry_unreadable: bool
    env: Any  # the Worker's bindings, supplied by the Durable Object runtime

    async def browser_role_for_request(self, request: object) -> str: ...

    async def may_manage_session(self, request: object) -> bool: ...
    async def may_read_session(self, request: object, role: str) -> bool: ...
    async def is_of_the_tenant(self, request: object) -> bool: ...
    async def identity_for_request(self, request: object) -> str | None: ...
    async def visitor_of(self, request: object) -> Visitor: ...
    def end_of(self, visitor: Visitor, role: str) -> End | None: ...
    async def end_without_right(self) -> None: ...
    def remember_holder(self, hijack_id: str, visitor: Visitor) -> None: ...
    def carry_over(self, visitor: Visitor) -> None: ...
    async def request_json(self, request: object) -> dict[str, object]: ...
    async def resolve_principal(self, request: object) -> tuple[Any, Any | None]: ...
    def persist_lease(self, session: object) -> None: ...
    def clear_lease(self) -> None: ...
    async def end_expired_lease(self) -> bool: ...
    async def report_to_registry(self, *, connected: bool | None) -> bool: ...
    async def push_worker_control(self, action: str, *, owner: str, lease_s: int) -> bool: ...
    def input_delivery_guard(self) -> Any: ...
    async def register_worker_socket(self, ws: CFWebSocket) -> bool: ...
    async def activate_worker_socket(self, ws: CFWebSocket) -> bool: ...
    async def unregister_worker_socket(self, ws: CFWebSocket) -> bool: ...
    async def remove_browser_socket(self, ws: CFWebSocket) -> bool: ...
    async def broadcast_hijack_state(self) -> None: ...
    async def send_hijack_state(self, ws: CFWebSocket) -> None: ...
    async def request_snapshot(self) -> None: ...
    async def take_screen(self, frame: dict[str, Any]) -> bool: ...
    async def request_analysis(self) -> bool: ...
    async def push_worker_input(self, data: str) -> bool: ...
    async def clear_shell(self) -> bool: ...
    async def _send_worker_frame(self, payload: dict[str, object]) -> bool: ...
    async def note_browser_ack(self, ws_id: str, acked_bytes: int) -> None: ...
    async def send_ws(self, ws: CFWebSocket, frame: dict[str, object]) -> None: ...
    async def broadcast_worker_frame(self, frame: object) -> None: ...
    def ws_key(self, ws: CFWebSocket) -> str: ...
    async def _ensure_entry(self) -> None: ...
    def _meets_people(self, ws: CFWebSocket) -> bool: ...
    def _socket_browser_role(self, ws: CFWebSocket) -> str: ...
    def _visitor_on(self, ws: CFWebSocket) -> Visitor | None: ...
    def _attachment_data(self, ws: CFWebSocket) -> dict[str, str]: ...
    def _attach_note(self, ws: CFWebSocket, name: str, value: str | None) -> None: ...
    def _set_browser_ownership_attachment(
        self,
        ws: CFWebSocket,
        hijack_id: str | None,
        *,
        resume_token: str | None = None,
        browser_role: str | None = None,
    ) -> None: ...
