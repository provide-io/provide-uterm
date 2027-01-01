#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for per-field config validation.

The cross-field rules are already recorded by ``gen_serverconfig_golden.py``.
This corpus covers the layer underneath them: what each individual field will
*accept*.

That layer is load-bearing for the same reason the cross-field rules are. A
config file is where a deployment's posture is set, and a field that quietly
takes a value it should not have taken has made a decision on the operator's
behalf:

* **A closed set of choices.** ``security.mode``, ``auth.identity_provider``
  and the rest are enumerations, and every one of them names a *less* safe option alongside the default. A value outside the
  set must be refused rather than falling back, because falling back picks one
  of those options without saying so.
* **A field nobody defined.** Every section forbids extras, so a typo is a
  startup failure rather than a setting that silently does nothing — including
  a security setting the operator believes is on.
* **A type that is not the field's.** Refused rather than coerced from
  anything, so ``block_private_connector_targets = "no"`` cannot read as true.

The corpus drives the real Pydantic models, so what is recorded is what the
reference accepts, the error class it raises, and where.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_configschema_golden.py
"""

from __future__ import annotations

import json
import types
import typing
from datetime import datetime
from pathlib import Path
from typing import Any, Literal

from pydantic import BaseModel, ValidationError

from provide.uterm.server import config_schema as schema
from provide.uterm.server.config_schema_gateway import GatewayConfig

OUT = Path(__file__).resolve().parent / "configschema_golden.json"

# The gateways' keys of the corpus gatewaypass.
_KEYS = json.loads(OUT.with_name("gatewaypass_golden.json").read_text("utf-8"))["keys"]
OFFICE = {"id": "office", "public_key": _KEYS["office"]["public_pem"]}
BRANCH = {"id": "branch", "public_key": _KEYS["branch"]["public_pem"]}

MODELS: dict[str, type[BaseModel]] = {
    "AuthConfig": schema.AuthConfig,
    "GatewayConfig": GatewayConfig,
    "AuditConfig": schema.AuditConfig,
    "UiConfig": schema.UiConfig,
    "RecordingConfig": schema.RecordingConfig,
    "ControlPlaneConfig": schema.ControlPlaneConfig,
    "SecurityConfig": schema.SecurityConfig,
    "TunnelConfig": schema.TunnelConfig,
    "WebhooksConfig": schema.WebhooksConfig,
    "ProfileStoreConfig": schema.ProfileStoreConfig,
    "ServerBindConfig": schema.ServerBindConfig,
    "PamConfig": schema.PamConfig,
    "GovernanceConfig": schema.GovernanceConfig,
    "SessionPersistenceConfig": schema.SessionPersistenceConfig,
    "GraphicalTargetConfig": schema.GraphicalTargetConfig,
    "SessionDefinition": schema.SessionDefinition,
}


def _describe(annotation: Any) -> dict[str, Any]:
    """Classify one field's annotation into the shape the TypeScript spec uses."""
    origin = typing.get_origin(annotation)
    if origin is Literal:
        return {"kind": "literal", "choices": list(typing.get_args(annotation))}
    if origin in (types.UnionType, typing.Union):
        args = [arg for arg in typing.get_args(annotation) if arg is not type(None)]
        described = _describe(args[0])
        described["optional"] = True
        return described
    if origin is list:
        return {"kind": "list", "item": _describe(typing.get_args(annotation)[0])}
    if origin is dict:
        return {"kind": "dict"}
    if annotation is bool:
        return {"kind": "bool"}
    if annotation is int:
        return {"kind": "int"}
    if annotation is float:
        return {"kind": "float"}
    if annotation is str:
        return {"kind": "str"}
    if annotation is Path:
        return {"kind": "path"}
    if annotation is datetime:
        return {"kind": "datetime"}
    if isinstance(annotation, type) and issubclass(annotation, BaseModel):
        return {"kind": "model", "name": annotation.__name__}
    return {"kind": "unknown", "name": getattr(annotation, "__name__", str(annotation))}


def _spec(model: type[BaseModel]) -> dict[str, Any]:
    """The field spec the port has to reproduce, read off the model itself."""
    fields: dict[str, Any] = {}
    for name, field in model.model_fields.items():
        described = _describe(field.annotation)
        described.setdefault("optional", False)
        described["required"] = field.is_required()
        fields[name] = described
    return fields


def _outcome(model: type[BaseModel], kwargs: dict[str, Any]) -> dict[str, Any]:
    """Whether the reference accepts these values, and what it says if not."""
    try:
        instance = model(**kwargs)
    except ValidationError as exc:
        return {
            "errors": [
                {"type": error["type"], "loc": list(error["loc"]), "msg": error["msg"]} for error in exc.errors()
            ]
        }
    accepted = json.loads(instance.model_dump_json())
    # The default session definition stamps its own creation time, which would
    # make this corpus differ from itself on every run. Dropped rather than
    # frozen: nothing here is about when a session was made.
    for session in accepted.get("sessions", []):
        session.pop("created_at", None)
    return {"accepted": accepted}


# Cases chosen for the decision each one pins, not for coverage of the type
# system: every enumeration is probed just outside its set, every boolean with
# the string that reads as its opposite, and every section with a name nobody
# defined.
CASES: list[tuple[str, str, dict[str, Any]]] = [
    ("SecurityConfig", "the default posture", {}),
    ("SecurityConfig", "the relaxed header set, named", {"mode": "dev"}),
    ("SecurityConfig", "a mode nobody defined", {"mode": "relaxed"}),
    ("SecurityConfig", "a mode in the wrong case", {"mode": "STRICT"}),
    ("SecurityConfig", "a mode that is not a string", {"mode": 1}),
    ("SecurityConfig", "a session visibility outside the set", {"default_session_visibility": "everyone"}),
    ("SecurityConfig", "a visibility the set has", {"default_session_visibility": "private"}),
    ("SecurityConfig", "a boolean written as a word", {"block_private_connector_targets": "no"}),
    ("SecurityConfig", "a boolean written as the string true", {"block_private_connector_targets": "true"}),
    ("SecurityConfig", "a boolean written as a number", {"block_private_connector_targets": 1}),
    ("SecurityConfig", "a boolean given a list", {"block_private_connector_targets": []}),
    ("SecurityConfig", "a boolean given a number outside the set", {"block_private_connector_targets": 2}),
    ("SecurityConfig", "a boolean given a word that is not one", {"block_private_connector_targets": "maybe"}),
    ("SecurityConfig", "a boolean written in capitals", {"block_private_connector_targets": "TRUE"}),
    ("SecurityConfig", "a boolean written as off", {"block_private_connector_targets": "off"}),
    ("SecurityConfig", "a boolean given null", {"block_private_connector_targets": None}),
    ("SecurityConfig", "a ushell kept off internal addresses", {"ushell_block_private_addresses": True}),
    ("SecurityConfig", "a ushell kept off some addresses", {"ushell_block_private_addresses": "some"}),
    ("SecurityConfig", "a setting that is gone", {"metrics_require_auth": True}),
    ("SecurityConfig", "a field nobody defined", {"block_private_connector_targetsh": True}),
    ("SecurityConfig", "two things wrong at once", {"mode": "relaxed", "block_private_connector_targets": []}),
    ("SecurityConfig", "a literal given null", {"mode": None}),
    (
        "SecurityConfig",
        "two things wrong, written the other way round",
        {"block_private_connector_targets": [], "mode": "relaxed"},
    ),
    (
        "SecurityConfig",
        "a name nobody defined alongside a bad value",
        {"block_private_connector_targetsh": True, "mode": "relaxed"},
    ),
    ("SecurityConfig", "a header given as null", {"csp": None}),
    ("SecurityConfig", "a header given as a number", {"csp": 5}),
    # The proxy every webhook request leaves through. Recorded as shown, so a
    # credential in it is masked; the value itself is kept whole. No message
    # quotes any part of what was refused.
    ("SecurityConfig", "an egress proxy", {"egress_proxy_url": "http://proxy.example:3128"}),
    (
        "SecurityConfig",
        "an egress proxy over TLS, with a trailing slash",
        {"egress_proxy_url": "https://10.0.0.5:3129/"},
    ),
    ("SecurityConfig", "an egress proxy on this machine", {"egress_proxy_url": "http://[::1]:3128"}),
    (
        "SecurityConfig",
        "an egress proxy with credentials",
        {"egress_proxy_url": "http://ops:hunter2@proxy.example:3128"},
    ),
    (
        "SecurityConfig",
        "an egress proxy with a user name alone",
        {"egress_proxy_url": "http://hunter2@proxy.example:3128"},
    ),
    ("SecurityConfig", "an egress proxy that is empty", {"egress_proxy_url": ""}),
    ("SecurityConfig", "an egress proxy without a scheme", {"egress_proxy_url": "proxy.example:3128"}),
    ("SecurityConfig", "a SOCKS egress proxy", {"egress_proxy_url": "socks5://proxy.example:1080"}),
    ("SecurityConfig", "an egress proxy without a host", {"egress_proxy_url": "http://:3128"}),
    (
        "SecurityConfig",
        "an egress proxy with two at signs",
        {"egress_proxy_url": "http://ops:hunt@er2@proxy.example:3128"},
    ),
    ("SecurityConfig", "an egress proxy without a port", {"egress_proxy_url": "http://proxy.example"}),
    ("SecurityConfig", "an egress proxy on port zero", {"egress_proxy_url": "http://proxy.example:0"}),
    ("SecurityConfig", "an egress proxy on a port past the last", {"egress_proxy_url": "http://proxy.example:65536"}),
    ("SecurityConfig", "an egress proxy whose port is a password", {"egress_proxy_url": "http://ops:hunter2"}),
    ("SecurityConfig", "an egress proxy with a path", {"egress_proxy_url": "http://proxy.example:3128/path"}),
    ("SecurityConfig", "an egress proxy with an empty query", {"egress_proxy_url": "http://proxy.example:3128?"}),
    ("SecurityConfig", "an egress proxy with an empty fragment", {"egress_proxy_url": "http://proxy.example:3128/#"}),
    ("SecurityConfig", "an egress proxy with a line feed", {"egress_proxy_url": "http://proxy.example:3128\n"}),
    (
        "SecurityConfig",
        "an egress proxy with a backslash",
        {"egress_proxy_url": "http://ops:hunter2\\@proxy.example:3128"},
    ),
    ("SecurityConfig", "an egress proxy at a metadata address", {"egress_proxy_url": "http://169.254.169.254:80"}),
    (
        "SecurityConfig",
        "an egress proxy at a mapped metadata address",
        {"egress_proxy_url": "http://[::ffff:169.254.169.254]:80"},
    ),
    (
        "SecurityConfig",
        "an egress proxy at the metadata name",
        {"egress_proxy_url": "http://metadata.google.internal:80"},
    ),
    (
        "SecurityConfig",
        "an egress proxy at a metadata address as a number",
        {"egress_proxy_url": "http://2852039166:80"},
    ),
    ("SecurityConfig", "an egress proxy that is not a string", {"egress_proxy_url": 3128}),
    ("AuthConfig", "an identity provider outside the set", {"identity_provider": "ldap"}),
    ("AuthConfig", "a setting there is none of", {"webhook_idp_on_failure": "deny"}),
    ("AuthConfig", "two gateways", {"gateways": [OFFICE, {**BRANCH, "allow_admin": True}]}),
    ("AuthConfig", "a gateway's id twice", {"gateways": [OFFICE, {**BRANCH, "id": "office"}]}),
    ("AuthConfig", "a gateway's key twice", {"gateways": [OFFICE, {**OFFICE, "id": "branch"}]}),
    (
        "AuthConfig",
        "a gateway's key twice, written differently",
        {"gateways": [OFFICE, {"id": "branch", "public_key": "\n" + OFFICE["public_key"].replace("\n", "\r\n")}]},
    ),
    ("AuthConfig", "gateways given one gateway", {"gateways": OFFICE}),
    ("AuthConfig", "a gateway that is a name", {"gateways": ["office"]}),
    ("AuthConfig", "a gateway inside the section that is refused", {"gateways": [OFFICE, {**BRANCH, "id": "-x"}]}),
    ("AuthConfig", "keys idle for a day", {"ssh_key_max_idle_days": 1}),
    ("AuthConfig", "keys idle for a year", {"ssh_key_max_idle_days": 365}),
    ("AuthConfig", "keys idle for no day", {"ssh_key_max_idle_days": 0}),
    ("AuthConfig", "keys idle for more than a year", {"ssh_key_max_idle_days": 366}),
    ("AuthConfig", "keys idle for half a day", {"ssh_key_max_idle_days": 0.5}),
    ("GatewayConfig", "a gateway", OFFICE),
    ("GatewayConfig", "a gateway that may bring admins", {**OFFICE, "allow_admin": True}),
    ("GatewayConfig", "nothing", {}),
    ("GatewayConfig", "a gateway without a key", {"id": "office"}),
    ("GatewayConfig", "a gateway with an empty key", {"id": "office", "public_key": ""}),
    ("GatewayConfig", "a gateway with a private key", {"id": "office", "public_key": _KEYS["office"]["private_pem"]}),
    ("GatewayConfig", "a gateway whose id is in capitals", {**OFFICE, "id": "Office"}),
    ("GatewayConfig", "a gateway without an id", {**OFFICE, "id": ""}),
    ("GatewayConfig", "a gateway whose id is too long", {**OFFICE, "id": "a" * 90}),
    ("GatewayConfig", "a gateway with a role", {**OFFICE, "role": "admin"}),
    ("GatewayConfig", "allow_admin given null", {**OFFICE, "allow_admin": None}),
    ("AuthConfig", "a clock skew that is not a number", {"clock_skew_seconds": "fifteen"}),
    ("AuthConfig", "a clock skew written as a string", {"clock_skew_seconds": "30"}),
    ("AuthConfig", "a clock skew written as a whole float", {"clock_skew_seconds": 30.0}),
    ("AuthConfig", "a clock skew written as a fraction", {"clock_skew_seconds": 30.5}),
    ("AuthConfig", "a clock skew given a boolean", {"clock_skew_seconds": True}),
    ("AuthConfig", "a clock skew given false", {"clock_skew_seconds": False}),
    ("AuthConfig", "a timeout given a whole number", {"webhook_idp_timeout_s": 3}),
    ("AuthConfig", "a timeout given false", {"webhook_idp_timeout_s": False}),
    ("AuthConfig", "a timeout that is not a number", {"webhook_idp_timeout_s": "soon"}),
    ("AuthConfig", "a list of algorithms", {"jwt_algorithms": ["RS256", "ES256"]}),
    ("AuthConfig", "a list given a bare string", {"jwt_algorithms": "RS256"}),
    ("AuthConfig", "a list with a number in it", {"jwt_algorithms": ["RS256", 256]}),
    ("AuthConfig", "a trusted proxy list", {"trusted_proxy_ips": ["10.0.0.1"]}),
    ("AuthConfig", "a field nobody defined", {"jwt_algorithm": ["RS256"]}),
    ("AuthConfig", "a clock skew written as a fractional string", {"clock_skew_seconds": "30.5"}),
    ("AuthConfig", "a clock skew written with spaces around it", {"clock_skew_seconds": " 30 "}),
    ("AuthConfig", "a clock skew given null", {"clock_skew_seconds": None}),
    ("AuthConfig", "a timeout given a boolean", {"webhook_idp_timeout_s": True}),
    ("AuthConfig", "a timeout written as a string", {"webhook_idp_timeout_s": "2.5"}),
    ("AuthConfig", "a string field given null", {"jwt_issuer": None}),
    ("AuthConfig", "an optional string given a number", {"jwt_jwks_url": 5}),
    ("AuthConfig", "a list given null", {"jwt_algorithms": None}),
    (
        "AuthConfig",
        "a bad field alongside an unsatisfiable combination",
        {"identity_provider": "webhook", "webhook_idp_require_signed_response": True, "clock_skew_seconds": "x"},
    ),
    ("TunnelConfig", "the default TTL", {}),
    ("TunnelConfig", "a TTL below the floor", {"token_ttl_s": 59}),
    ("TunnelConfig", "a TTL at the floor", {"token_ttl_s": 60}),
    ("TunnelConfig", "a TTL of zero", {"token_ttl_s": 0}),
    ("TunnelConfig", "a negative TTL", {"token_ttl_s": -1}),
    ("TunnelConfig", "a transport outside the set", {"token_transport": "header"}),
    ("TunnelConfig", "a samesite outside the set", {"cookie_samesite": "Lax"}),
    ("TunnelConfig", "a samesite the set has", {"cookie_samesite": "none"}),
    ("TunnelConfig", "a low TTL and a bad transport at once", {"token_ttl_s": 10, "token_transport": "header"}),
    ("TunnelConfig", "a TTL that is not a number at all", {"token_ttl_s": "an hour"}),
    ("ControlPlaneConfig", "a backend outside the set", {"backend": "postgres"}),
    ("ControlPlaneConfig", "a sqlite backend with nowhere to store", {"backend": "sqlite"}),
    (
        "ControlPlaneConfig",
        "a sqlite backend with somewhere to store",
        {"backend": "sqlite", "database_url": "sqlite:///x.db"},
    ),
    ("ControlPlaneConfig", "a reap interval of zero", {"reap_interval_s": 0}),
    ("ControlPlaneConfig", "a negative reap retention", {"reap_retention_s": -1}),
    ("ControlPlaneConfig", "a reap retention of zero", {"reap_retention_s": 0}),
    ("RecordingConfig", "a store outside the set", {"store_type": "s3"}),
    ("RecordingConfig", "a control-channel mode outside the set", {"control_channel_mode": "include"}),
    ("RecordingConfig", "the wire control-channel mode", {"control_channel_mode": "wire"}),
    ("RecordingConfig", "a negative size bound", {"max_bytes": -1}),
    ("RecordingConfig", "a negative retention", {"retention_s": -1}),
    ("RecordingConfig", "a directory given as a string", {"directory": "/var/rec"}),
    ("RecordingConfig", "a directory given a number", {"directory": 5}),
    ("RecordingConfig", "a directory with a trailing slash", {"directory": "/var/rec/"}),
    ("RecordingConfig", "a directory given as empty", {"directory": ""}),
    ("RecordingConfig", "a relative directory", {"directory": "rec/../rec"}),
    ("RecordingConfig", "a directory written from here", {"directory": "./rec"}),
    ("RecordingConfig", "a directory given null", {"directory": None}),
    ("RecordingConfig", "a batch size that is not a number", {"flush_batch_size": "many"}),
    ("UiConfig", "a mount path with no leading slash", {"app_path": "app"}),
    ("UiConfig", "a mount path with a trailing slash", {"app_path": "/app/"}),
    ("UiConfig", "a mount path of only slashes", {"assets_path": "///"}),
    ("UiConfig", "a protocol-relative mount path", {"app_path": "//evil.example"}),
    ("UiConfig", "a mount path led by a backslash", {"assets_path": "/\\evil.example/"}),
    ("UiConfig", "an empty mount path", {"app_path": ""}),
    ("UiConfig", "a mount path that is not a string", {"app_path": 5}),
    ("UiConfig", "a field nobody defined", {"xterm_cdn_sri": "sha384-x"}),
    ("ServerBindConfig", "the derived public base URL", {}),
    ("ServerBindConfig", "an explicit public base URL", {"public_base_url": "https://uterm.example"}),
    ("ServerBindConfig", "a port written as a string", {"port": "8080"}),
    ("ServerBindConfig", "a port that is not a number", {"port": "eighty"}),
    ("ServerBindConfig", "a session cap given as null", {"max_sessions": None}),
    ("ServerBindConfig", "a session cap given a number", {"max_sessions": 10}),
    ("ServerBindConfig", "an origin list", {"allowed_origins": ["https://a.example"]}),
    ("GovernanceConfig", "built-in output rules", {"output_policy": "default"}),
    ("GovernanceConfig", "unknown output mode", {"output_policy": "other"}),
    ("GovernanceConfig", "missing output URL", {"output_policy": "webhook"}),
    ("GovernanceConfig", "unused output URL", {"output_policy_webhook_url": "https://policy.example/"}),
    ("GovernanceConfig", "invalid output timeout", {"output_policy_webhook_timeout_s": 0}),
    ("GovernanceConfig", "excessive output timeout", {"output_policy_webhook_timeout_s": 61}),
    (
        "GovernanceConfig",
        "output webhook",
        {"output_policy": "webhook", "output_policy_webhook_url": "https://policy.example/"},
    ),
    (
        "GovernanceConfig",
        "cleartext output URL",
        {"output_policy": "webhook", "output_policy_webhook_url": "http://policy.example/"},
    ),
    (
        "GovernanceConfig",
        "blank output key",
        {
            "output_policy": "webhook",
            "output_policy_webhook_url": "https://policy.example/",
            "output_policy_webhook_secret": " ",
        },
    ),
    ("GovernanceConfig", "a cleartext policy webhook", {"policy_webhook_url": "http://policy.example/hook"}),
    ("GovernanceConfig", "a loopback policy webhook", {"policy_webhook_url": "http://127.0.0.1:9000/hook"}),
    ("GovernanceConfig", "a cleartext registry webhook", {"registry_webhook_url": "http://registry.example"}),
    ("GovernanceConfig", "a cleartext authz webhook", {"authz_webhook_url": "http://authz.example"}),
    ("GovernanceConfig", "a cleartext behavioural audit sink", {"behavioral_audit_url": "http://audit.example"}),
    ("GovernanceConfig", "a cleartext telemetry webhook", {"telemetry_webhook_url": "http://telemetry.example"}),
    ("GovernanceConfig", "a secure telemetry webhook", {"telemetry_webhook_url": "https://telemetry.example"}),
    ("GovernanceConfig", "a webhook with no scheme at all", {"policy_webhook_url": "policy.example/hook"}),
    ("GovernanceConfig", "a keystroke ceiling given as null", {"behavioral_max_cps": None}),
    ("GovernanceConfig", "a keystroke ceiling given a number", {"behavioral_max_cps": 40}),
    ("GovernanceConfig", "a keystroke ceiling given a list", {"behavioral_max_cps": []}),
    ("AuditConfig", "a field nobody defined", {"chain_path": "/var/log/chain.jsonl"}),
    ("WebhooksConfig", "loopback destinations allowed", {"allow_loopback_destinations": True}),
    ("WebhooksConfig", "a field nobody defined", {"allow_loopback": True}),
    ("ProfileStoreConfig", "a directory given as a string", {"directory": "/srv/profiles"}),
    ("PamConfig", "a mode outside the set", {"mode": "record"}),
    ("PamConfig", "the capture mode", {"mode": "capture"}),
    ("PamConfig", "a peer uid list", {"require_peer_uids": [0, 1000]}),
    ("PamConfig", "a peer uid list with a string in it", {"require_peer_uids": ["root"]}),
    ("PamConfig", "no peer uid list at all", {"require_peer_uids": None}),
    # Who may connect to a capture socket: the owner, or the owner and the
    # directory's group. Anything wider hands the terminal to more users, and a
    # string or a bool is refused before it could be read as a number.
    ("PamConfig", "capture sockets owner-only", {"capture_socket_mode": 0o600}),
    ("PamConfig", "capture sockets shared with the group", {"capture_socket_mode": 0o660}),
    ("PamConfig", "capture sockets anyone may connect to", {"capture_socket_mode": 0o666}),
    ("PamConfig", "capture sockets the group may only read", {"capture_socket_mode": 0o640}),
    ("PamConfig", "capture sockets with the owner's exec bit", {"capture_socket_mode": 0o700}),
    ("PamConfig", "capture sockets with no permissions", {"capture_socket_mode": 0}),
    ("PamConfig", "a negative capture socket mode", {"capture_socket_mode": -0o600}),
    ("PamConfig", "a capture socket mode written as a string", {"capture_socket_mode": "0o660"}),
    ("PamConfig", "a capture socket mode written in decimal digits", {"capture_socket_mode": "432"}),
    ("PamConfig", "a capture socket mode given a bool", {"capture_socket_mode": True}),
    ("PamConfig", "a capture socket mode given null", {"capture_socket_mode": None}),
    ("GraphicalTargetConfig", "a seeded target", {"target_id": "vm-1", "target_address": "10.0.0.5:5900"}),
    ("GraphicalTargetConfig", "protocol-specific parameters", {"config": {"vm_name": "win11"}}),
    ("GraphicalTargetConfig", "parameters given a list", {"config": []}),
    ("GraphicalTargetConfig", "parameters given null", {"config": None}),
    ("GraphicalTargetConfig", "a size that is not a number", {"width": "wide"}),
    (
        "SessionPersistenceConfig",
        "capture sessions kept",
        {"persist_capture": True, "previous_keep_days": 7, "state_dir": "/var/lib/uterm/capture-sessions/"},
    ),
    ("SessionPersistenceConfig", "capture sessions kept with nowhere to keep them", {"persist_capture": True}),
    ("SessionPersistenceConfig", "a relative state directory", {"state_dir": "./state"}),
    ("SessionPersistenceConfig", "a state directory given null", {"state_dir": None}),
    ("SessionPersistenceConfig", "a state directory given a number", {"state_dir": 5}),
    ("SessionPersistenceConfig", "previous days below zero", {"previous_keep_days": -1}),
    ("SessionPersistenceConfig", "scrollback past its bound", {"previous_scrollback_lines": 10001}),
    (
        "SessionPersistenceConfig",
        "both bounds broken at once",
        {"previous_keep_days": 3651, "previous_scrollback_lines": -1},
    ),
    ("SessionPersistenceConfig", "previous days written as a word", {"previous_keep_days": "week"}),
    ("SessionPersistenceConfig", "a field nobody defined", {"persist_captures": True}),
]

TOP_LEVEL_CASES: list[tuple[str, dict[str, Any]]] = [
    ("a worker cap of zero", {"max_workers": 0}),
    ("a negative worker cap", {"max_workers": -1}),
    ("a worker cap of one", {"max_workers": 1}),
    ("an environment outside the set", {"environment": "staging"}),
    ("the dev environment, named", {"environment": "dev"}),
    ("a frame policy outside the set", {"worker_frame_on_invalid": "close"}),
    ("an invalid join screen policy", {"join_screen_timeout": "close"}),
    ("a shared retry on join", {"join_screen_timeout": "retry"}),
    ("a warning on join", {"join_screen_timeout": "warn"}),
    ("the reject frame policy", {"worker_frame_on_invalid": "reject"}),
    ("a browser rate limit given a whole number", {"browser_rate_limit_per_sec": 10}),
    # The REST hijack ceilings. A rate limit is trusted once configured, so
    # every value that cannot be honoured verbatim is refused rather than
    # reinterpreted. Zero is ambiguous between "unlimited" and "refuse
    # everything". The whole band under 1/s is refused for the second of
    # those reasons and not for ambiguity: a bucket's burst is one second of
    # its rate, so a sub-1/s bucket never holds a whole token and denies
    # every call forever — 0.5 means "never", not "one call every two
    # seconds". Non-finite values are refused because inf passes every >=
    # bound and would silently mean no limit at all. Fractions at or above
    # the floor are a real policy and are accepted.
    ("a REST acquire ceiling", {"rest_acquire_rate_limit_per_sec": 2}),
    ("a REST send ceiling", {"rest_send_rate_limit_per_sec": 100}),
    ("a fractional REST acquire ceiling", {"rest_acquire_rate_limit_per_sec": 2.5}),
    ("the tightest REST ceiling there is", {"rest_acquire_rate_limit_per_sec": 1}),
    ("a REST acquire ceiling of zero", {"rest_acquire_rate_limit_per_sec": 0}),
    ("a REST send ceiling of zero", {"rest_send_rate_limit_per_sec": 0}),
    ("a negative REST acquire ceiling", {"rest_acquire_rate_limit_per_sec": -1}),
    ("a REST send ceiling under the floor", {"rest_send_rate_limit_per_sec": 0.5}),
    ("a REST acquire ceiling a hair under the floor", {"rest_acquire_rate_limit_per_sec": 0.99}),
    ("a REST acquire ceiling that is not a number", {"rest_acquire_rate_limit_per_sec": "fast"}),
    # The reference also refuses inf/-inf/nan on these two fields — inf passes
    # every >= bound, so accepting it would silently mean no limit at all.
    # Those cases are NOT recorded here because JSON has no way to spell them:
    # json.dumps emits bare `Infinity`/`NaN`, which JSON.parse rejects, so a
    # corpus carrying them would be unreadable by the ports meant to replay it.
    # TOML *can* spell them (`x = inf`), so every port still has to implement
    # the refusal; it is pinned by the reference's own unit tests
    # (tests/server/test_config.py::..._rejects_positive_infinity_... and
    # siblings) rather than by this corpus.
    ("a field nobody defined", {"max_worker": 10}),
    ("a section given a scalar", {"auth": "jwt"}),
    ("a section given null", {"auth": None}),
    ("a bad value inside a section", {"auth": {"identity_provider": "ldap"}}),
    ("a name nobody defined inside a section", {"security": {"mdoe": "dev"}}),
    ("an unsatisfiable combination inside a section", {"audit": {"chain_enabled": True}}),
    ("a cleartext URL inside a section", {"pam": {"relay_url": "http://relay.example"}}),
    ("a section that is fine", {"tunnel": {"token_ttl_s": 120}}),
    ("a bad value two sections deep", {"graphical_targets": [{"width": "wide"}]}),
    ("a list of sections given one section", {"graphical_targets": {"target_id": "vm-1"}}),
    ("a session definition", {"sessions": [{"session_id": "s1"}]}),
]


def main() -> None:
    corpus = {
        "specs": {name: _spec(model) for name, model in MODELS.items()},
        "top_level_spec": _spec(schema.UtermServerConfig),
        "cases": [
            {"model": model, "name": name, "kwargs": kwargs, **_outcome(MODELS[model], kwargs)}
            for model, name, kwargs in CASES
        ],
        "top_level_cases": [
            {"name": name, "kwargs": kwargs, **_outcome(schema.UtermServerConfig, kwargs)}
            for name, kwargs in TOP_LEVEL_CASES
        ],
    }
    # NOT sorted: a section's fields are recorded in the order the model
    # declares them, and that order is what the reference reports errors in.
    # Sorting here would record a different report than the one an operator
    # reads.
    OUT.write_text(json.dumps(corpus, indent=2) + "\n")
    print(f"wrote {OUT} ({len(corpus['cases'])} cases)")


if __name__ == "__main__":
    main()
