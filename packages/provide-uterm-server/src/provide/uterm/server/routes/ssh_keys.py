#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Registering the SSH keys that people log in with through a gateway.

The rules are those of ``docs/decisions/ard-ssh-gateway-login.md``. A server without
gateways does not have these routes.
"""

from __future__ import annotations

from dataclasses import asdict
from typing import TYPE_CHECKING, Annotated, Any

from fastapi import APIRouter, Body, HTTPException, Query, Request
from fastapi.responses import HTMLResponse, RedirectResponse

from provide.uterm.server.audit import audit_event
from provide.uterm.server.config_schema import mount_prefix
from provide.uterm.server.gateway_pass import KEYS_PAGE
from provide.uterm.server.routes._helpers import authz, principal, source_ip
from provide.uterm.server.routes.pages import _is_secure_request, _set_page_cookies
from provide.uterm.server.ssh_key_text import (
    MAX_KEY_NAME_CHARS,
    PublicKey,
    SshKeyTextError,
    clean_name,
    is_plain_text,
    parse_public_key,
)
from provide.uterm.server.ssh_keys import (
    MAX_KEY_LIFETIME_S,
    MIN_KEY_LIFETIME_S,
    SshKeys,
    SshKeyTakenError,
    TooManySshKeysError,
    is_ordinary_sign_in,
)
from provide.uterm.server.ui import ssh_keys_page_html

if TYPE_CHECKING:
    from provide.uterm.control.plane.ssh_key import SshKeyRecord
    from provide.uterm.server.auth import Principal
    from provide.uterm.server.gateway_login import GatewayLogins

_OWN_FIELDS = frozenset({"public_key", "name"})
#: What makes it a key for somebody else. All three are given, or none.
_GIVEN_FIELDS = frozenset({"subject", "role", "expires_in_s"})
_ROLES = ("viewer", "operator", "admin")
_MAX_SUBJECT_CHARS = 256


def create_ssh_keys_router() -> APIRouter:
    """Return the router of ``/api/ssh-keys``."""
    router = APIRouter(prefix="/api/ssh-keys")
    # Not methods=[...]: Starlette upper-cases those, and GET is the default, so
    # that a mutant of either could not be told from it.
    router.get("")(list_ssh_keys)
    router.post("")(add_ssh_key)
    # A fingerprint may hold a slash.
    router.delete("/{fingerprint:path}")(remove_ssh_key)
    return router


def create_ssh_keys_page_router(app_path: str) -> APIRouter:
    """The page for SSH keys among the other pages, and where every gateway says it is."""
    router = APIRouter()
    page = f"{mount_prefix(app_path)}/ssh-keys"
    router.get(page, response_class=HTMLResponse)(ssh_keys_view)
    if page != KEYS_PAGE:
        # Relative, so that it holds behind a proxy that serves this below a path.
        async def moved() -> RedirectResponse:
            return RedirectResponse(f"..{page}")

        router.get(KEYS_PAGE, response_class=RedirectResponse)(moved)
    return router


async def ssh_keys_view(request: Request) -> HTMLResponse:
    cfg = request.app.state.uterm_config
    response = HTMLResponse(ssh_keys_page_html(cfg.server.title, cfg.ui.assets_path, mount_prefix(cfg.ui.app_path)))
    who = principal(request).name
    _set_page_cookies(response, request, cfg, who, "operator", secure=_is_secure_request(request))
    return response


async def list_ssh_keys(
    request: Request, everybody: Annotated[bool, Query(alias="all")] = False
) -> list[dict[str, Any]]:
    """The caller's own keys or, for an admin who asks, those of their tenant: all, if they have none."""
    caller = principal(request)
    if everybody and not await authz(request).is_admin(caller):
        raise HTTPException(status_code=403, detail="admin role required")
    records = await _keys(request).list_for(caller, as_admin=everybody)
    return [_shown(request, record) for record in records]


async def add_ssh_key(request: Request, payload: Annotated[dict[str, Any], Body(...)]) -> dict[str, Any]:
    """Register a key: the caller's own or, if they are an admin, somebody else's."""
    caller = principal(request)
    if not is_ordinary_sign_in(caller) or "x-api-key" in request.headers:
        raise HTTPException(status_code=403, detail="sign in yourself to add an SSH key")
    given = not _GIVEN_FIELDS.isdisjoint(payload)
    if given and not await authz(request).is_admin(caller):
        raise HTTPException(status_code=403, detail="admin role required")
    if not set(payload) <= _OWN_FIELDS | _GIVEN_FIELDS:
        raise HTTPException(status_code=422, detail="only public_key, name, subject, role and expires_in_s are taken")
    key, name = _key(payload), _name(payload)
    try:
        if given:
            record = await _keys(request).add_for(caller, key, name, **_owner(payload))
        else:
            record = await _keys(request).add_own(caller, key, name)
    except SshKeyTakenError:
        raise HTTPException(status_code=409, detail="this key is registered already") from None
    except TooManySshKeysError as exc:
        raise HTTPException(status_code=409, detail=str(exc)) from None
    _audit("ssh_key.add", request, caller, record, role=record.role, expires_at=record.expires_at)
    return _shown(request, record)


async def remove_ssh_key(request: Request, fingerprint: str) -> dict[str, Any]:
    """Remove a key, and end what was opened with it."""
    caller = principal(request)
    as_admin = await authz(request).is_admin(caller)
    if not as_admin and not is_ordinary_sign_in(caller):
        raise HTTPException(status_code=403, detail="sign in yourself to remove an SSH key")
    record = await _keys(request).remove(fingerprint, caller, as_admin=as_admin)
    if record is None:
        raise HTTPException(status_code=404, detail="unknown SSH key")
    _audit("ssh_key.remove", request, caller, record)
    await _logins(request).recheck([fingerprint])
    return {"ok": True, "fingerprint": fingerprint}


def _logins(request: Request) -> GatewayLogins:
    logins: GatewayLogins = request.app.state.uterm_gateway_logins
    return logins


def _keys(request: Request) -> SshKeys:
    return _logins(request).keys


def _shown(request: Request, record: SshKeyRecord) -> dict[str, Any]:
    return asdict(record) | {"refused": _keys(request).why_refused(record)}


def _key(payload: dict[str, Any]) -> PublicKey:
    line = payload.get("public_key")
    if not isinstance(line, str):
        raise HTTPException(status_code=422, detail="public_key must be the line of a public key")
    try:
        return parse_public_key(line)
    except SshKeyTextError as exc:
        raise HTTPException(status_code=422, detail=str(exc)) from None


def _name(payload: dict[str, Any]) -> str:
    raw = payload.get("name")
    name = clean_name(raw) if isinstance(raw, str) else None
    if name is None:
        raise HTTPException(status_code=422, detail=f"name must be 1 to {MAX_KEY_NAME_CHARS} visible characters")
    return name


def _owner(payload: dict[str, Any]) -> dict[str, Any]:
    """Whom an admin gives a key to, what it may do and for how long: all of it has to be said."""
    subject, role = payload.get("subject"), payload.get("role")
    if not isinstance(subject, str) or not _may_be_a_person(subject):
        raise HTTPException(status_code=422, detail="subject must name the person or the program")
    if role not in _ROLES:
        raise HTTPException(status_code=422, detail="role must be viewer, operator or admin")
    seconds: Any = payload.get("expires_in_s")
    if not _is_lifetime(seconds):
        raise HTTPException(
            status_code=422,
            detail=f"expires_in_s must be a whole number from {MIN_KEY_LIFETIME_S} to {MAX_KEY_LIFETIME_S}",
        )
    return {"subject_id": subject, "role": role, "expires_in_s": int(seconds)}


def _is_lifetime(seconds: object) -> bool:
    # Not every language tells 60.0 from 60, so both are taken. Text is not.
    return (
        isinstance(seconds, int | float)
        and not isinstance(seconds, bool)
        and MIN_KEY_LIFETIME_S <= seconds <= MAX_KEY_LIFETIME_S
        and seconds == int(seconds)
    )


def _may_be_a_person(subject: str) -> bool:
    return (
        is_plain_text(subject, _MAX_SUBJECT_CHARS)
        and subject != "anonymous"
        and not subject.startswith(("share:", "apikey:"))
    )


def _audit(action: str, request: Request, caller: Principal, record: SshKeyRecord, **detail: Any) -> None:
    audit_event(
        action,
        principal=caller.subject_id,
        tenant_id=caller.tenant_id,
        source_ip=source_ip(request),
        detail={
            "fingerprint": record.fingerprint,
            "subject": record.subject_id,
            "tenant_id": record.tenant_id,
            "name": record.name,
            **detail,
        },
    )
