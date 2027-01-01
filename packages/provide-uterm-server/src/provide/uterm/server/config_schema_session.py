#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Config-backed session definition model, split out of ``config_schema``.

This module holds the single largest Pydantic model in the server config
schema (:class:`SessionDefinition`). It is a pure model class — mutmut SKIPS
every ``@model_validator`` / ``@field_validator`` / ``@classmethod`` by design,
and class-body field defaults aren't inside a function, so this module carries
**zero** mutants. The two undecorated, mutation-bearing helpers (``_clean_path``
and the ``_require_secure_url`` SSRF guard) deliberately stay in
``config_schema`` so that module keeps a non-empty mutant set (``total>0``).

``config_schema`` re-exports :class:`SessionDefinition` (and
``SERVER_BUILTIN_CONNECTOR_TYPES``) so existing imports of the form
``from provide.uterm.server.config_schema import SessionDefinition`` keep
resolving.
"""

from __future__ import annotations

import re
from datetime import UTC, datetime
from typing import TYPE_CHECKING, Any, Literal
from unicodedata import category

from pydantic import Field, field_validator, model_validator

from provide.uterm.bridge.contracts import InputMode, Visibility  # noqa: TC001
from provide.uterm.server.api_keys import configured_tenant_id
from provide.uterm.server.config_schema_base import SERVER_BUILTIN_CONNECTOR_TYPES, ServerBaseModel
from provide.uterm.server.connector_secrets import masked_connector_config

if TYPE_CHECKING:
    from collections.abc import Iterable

#: The longest session id, in UTF-8 bytes. A recording is ``<id>.jsonl`` and a
#: retired one ``<id>.<19-digit ns>-<8 hex>.jsonl`` (35 bytes past the id); 200
#: keeps both inside the 255-byte filename limit, so every id can be retired.
#: The same limit holds in every port.
MAX_SESSION_ID_BYTES = 200


def is_session_id_text(value: str) -> bool:
    """Whether *value* is made of what may name a session: letters, digits, ``_`` and ``-`` of any script.

    Python counts a number that is no digit (``²``, ``½``, ``①``) among its word
    characters. The matcher of the routes does not, so a session of that name
    could be created and then not be addressed.
    """
    return re.fullmatch(r"[\w\-]+", value) is not None and all(category(char) != "No" for char in value)


def validate_external(session_id: str, connector_config: object) -> None:
    """The worker owns its process. Only a portable worker id identifies it."""
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]{0,63}", session_id):
        raise ValueError("invalid external session id")
    if connector_config:
        raise ValueError("external sessions do not accept connector_config")


class SessionDefinition(ServerBaseModel):
    """Config-backed definition for a named hosted terminal session."""

    session_id: str
    display_name: str = ""
    connector_type: str = "shell"
    connector_config: dict[str, Any] = Field(default_factory=dict)
    input_mode: InputMode = "open"
    auto_start: bool = True
    tags: list[str] = Field(default_factory=list)
    recording_enabled: bool | None = None
    created_at: datetime = Field(default_factory=lambda: datetime.now(UTC))
    owner: str | None = None
    # Whose the session is: people of another tenant do not reach it, and an
    # owner is somebody of this one. Without it, it belongs to no tenant.
    tenant_id: str | None = None
    visibility: Visibility = "public"
    ephemeral: bool = False
    # Workers without a definition still meet each other. A configured session opts in.
    presence: bool = False
    auto_transfer_idle_s: int = 30
    keystroke_queue: Literal["display", "replay"] = "display"
    keystroke_replay_confirm: bool = True

    def __repr_args__(self) -> Iterable[tuple[str | None, Any]]:
        """Print the connector config without the credentials it holds."""
        for name, value in super().__repr_args__():
            yield name, masked_connector_config(value) if name == "connector_config" else value

    @model_validator(mode="before")
    @classmethod
    def _collect_connector_config(cls, value: Any) -> Any:
        if not isinstance(value, dict):
            return value
        data = dict(value)
        if "display_name" not in data or data.get("display_name") is None:
            session_id = str(data.get("session_id", "")).strip()
            if session_id:
                data["display_name"] = session_id
        known_fields = set(cls.model_fields)
        given = data.get("connector_config", {})
        if not isinstance(given, dict):
            # Not its value: it may be a credential written in the wrong place.
            raise ValueError(f"invalid connector_config for {data.get('session_id')}: it must be a table")
        connector_config = dict(given)
        for key in list(data):
            if key in known_fields:
                continue
            connector_config[key] = data.pop(key)
        data["connector_config"] = connector_config
        return data

    @model_validator(mode="after")
    def _external_session(self) -> SessionDefinition:
        if self.connector_type == "external":
            validate_external(self.session_id, self.connector_config)
            self.auto_start = False
            self.input_mode = "hijack"
        return self

    @field_validator("session_id")
    @classmethod
    def _validate_session_id(cls, value: str) -> str:
        session_id = value.strip()
        if not session_id:
            raise ValueError("session_id is required for each [[sessions]] entry")
        if not is_session_id_text(session_id):
            raise ValueError(f"session_id must match ^[\\w\\-]+$, got: {session_id!r}")
        if len(session_id.encode("utf-8")) > MAX_SESSION_ID_BYTES:
            raise ValueError(f"session_id must be at most {MAX_SESSION_ID_BYTES} bytes (UTF-8), got: {session_id!r}")
        return session_id

    @field_validator("tenant_id")
    @classmethod
    def _validate_tenant_id(cls, value: str | None) -> str | None:
        return configured_tenant_id(value)

    @field_validator("connector_type")
    @classmethod
    def _validate_connector_type(cls, value: str, info: Any) -> str:
        connector_type = value.strip() or "shell"
        session_id = ""
        if isinstance(info.data, dict):
            session_id = str(info.data.get("session_id", "")).strip()

        # Only validate against the registry if it's already populated.
        # This prevents circular dependency issues during startup.
        try:
            from provide.uterm.server.connectors import registered_types

            known = registered_types()
            valid = known | SERVER_BUILTIN_CONNECTOR_TYPES
            if known and connector_type not in valid:
                label = session_id or "<unknown>"
                raise ValueError(
                    f"invalid connector_type for {label!r}: {connector_type!r} — must be one of {sorted(valid)}"
                )
        except ImportError:  # pragma: no cover — server.connectors is always present in this package
            # Fallback for environments where server.connectors isn't available
            pass
        return connector_type

    @field_validator("display_name")
    @classmethod
    def _validate_display_name(cls, value: str, info: Any) -> str:
        if value == "":
            if isinstance(info.data, dict):
                return str(info.data.get("session_id", ""))
            return ""
        return str(value)

    @field_validator("input_mode", mode="before")
    @classmethod
    def _validate_input_mode(cls, value: Any, info: Any) -> Any:
        if value not in ("hijack", "open"):
            session_id = ""
            if isinstance(info.data, dict):
                session_id = str(info.data.get("session_id", "")).strip()
            raise ValueError(f"invalid input_mode for {session_id or '<unknown>'}: {value}")
        return value

    @field_validator("visibility", mode="before")
    @classmethod
    def _validate_visibility(cls, value: Any, info: Any) -> Any:
        if value not in ("public", "operator", "private"):
            session_id = ""
            if isinstance(info.data, dict):
                session_id = str(info.data.get("session_id", "")).strip()
            raise ValueError(f"invalid visibility for {session_id or '<unknown>'}: {value!r}")
        return value
