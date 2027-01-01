//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a server runs as when its config file says nothing.
 *
 * Port of the defaults in `provide.uterm.server.config_schema`. The TOML
 * loader merges a document over these, so every value a deployment does not
 * set comes from here — which makes them the actual default posture rather
 * than a description of one.
 *
 * Transcribed from the recorded corpus once, so the test comparing the two
 * could not have failed the day it was written. Its job is drift: it fails the
 * moment a default changes on either side.
 */

import * as defaults from "../defaults/capture.ts";

/** A configuration document, as the loader passes one around. */
export type ServerConfigDocument = Readonly<Record<string, unknown>>;

/**
 * The default configuration.
 *
 * Frozen at every level: it is shared by every load, and a caller mutating it
 * would change what the *next* load defaults to.
 */
export const SERVER_CONFIG_DEFAULTS: ServerConfigDocument = deepFreeze({
  allow_stale_owner_role_resume: false,
  audit: {
    chain_enabled: false,
    chain_file: null,
  },
  auth: {
    allow_adhoc_browser_observers: false,
    api_keys_enabled: false,
    cf_access_team_domain: null,
    clock_skew_seconds: 15,
    delegate_roles: true,
    gateways: [],
    header_mode_acknowledged: false,
    identity_provider: "local",
    jwt_algorithms: ["HS256"],
    jwt_audience: "provide-uterm-server",
    jwt_default_role: null,
    jwt_issuer: "provide-uterm",
    jwt_jwks_url: null,
    jwt_public_key_pem: null,
    jwt_roles_claim: "roles",
    jwt_scopes_claim: "scope",
    jwt_tenant_claim: "tenant_id",
    mode: "dev_token",
    principal_cookie: "uterm_principal",
    principal_header: "x-uterm-principal",
    require_jwt_in_production: false,
    role_cookie: "uterm_role",
    role_header: "x-uterm-role",
    ssh_key_max_idle_days: 30,
    surface_cookie: "uterm_surface",
    tenant_cookie: "uterm_tenant",
    tenant_header: "x-uterm-tenant",
    token_cookie: "uterm_token",
    trusted_proxy_ips: [],
    webhook_idp_forward_cookies: [],
    webhook_idp_forward_headers: [],
    webhook_idp_require_response_nonce: false,
    webhook_idp_require_signed_response: true,
    webhook_idp_secret: null,
    webhook_idp_timeout_s: 2.0,
    webhook_idp_url: null,
    worker_bearer_token: null,
  },
  browser_rate_limit_per_sec: 300.0,
  control_plane: {
    backend: "memory",
    database_url: null,
    reap_interval_s: 3600,
    reap_retention_s: 604800,
  },
  environment: "production",
  fanout_allow_unknown_members: false,
  join_screen_timeout: "keep",
  governance: {
    authz_webhook_secret: null,
    authz_webhook_timeout_s: 2.0,
    authz_webhook_url: null,
    behavioral_audit_interval_s: 30.0,
    behavioral_audit_secret: null,
    behavioral_audit_url: null,
    behavioral_fail_open: false,
    behavioral_max_cps: null,
    behavioral_min_jitter: null,
    discovery_provider: "webhook",
    external_connectors: [],
    policy_webhook_secret: null,
    output_policy: "off",
    output_policy_webhook_secret: null,
    output_policy_webhook_timeout_s: 2.0,
    output_policy_webhook_url: null,
    policy_webhook_timeout_s: 2.0,
    policy_webhook_url: null,
    registry_webhook_interval_s: 60.0,
    registry_webhook_secret: null,
    registry_webhook_url: null,
    telemetry_webhook_secret: null,
    telemetry_webhook_timeout_s: 2.0,
    telemetry_webhook_url: null,
  },
  graphical_targets: [],
  max_connections_per_principal: 25,
  max_workers: 10000,
  pam: {
    auto_session: false,
    auto_session_command: defaults.PAM_AUTO_SESSION_COMMAND,
    capture_owner: defaults.PAM_CAPTURE_OWNER,
    capture_owner_hook_secret: null,
    capture_owner_hook_timeout_s: defaults.PAM_CAPTURE_OWNER_HOOK_TIMEOUT_S,
    capture_owner_hook_url: null,
    capture_socket_dir: null,
    capture_socket_mode: defaults.OWNER_ONLY_CAPTURE_SOCKET_MODE,
    mode: defaults.PAM_MODE,
    notify_socket: null,
    relay_token: null,
    relay_url: null,
    require_peer_uids: null,
    tenant_id: null,
  },
  profiles: {
    directory: ".uterm-profiles",
  },
  recording: {
    control_channel_mode: "exclude",
    directory: ".uterm-recordings",
    enabled_by_default: false,
    flush_batch_size: 100,
    flush_interval_s: 5.0,
    max_bytes: 0,
    redact_sensitive: true,
    retention_s: 0,
    screen_interval_s: 0.0,
    store_type: "local",
    webhook_secret: null,
    webhook_timeout_s: 2.0,
    webhook_url: null,
  },
  rest_acquire_rate_limit_per_sec: 5.0,
  rest_send_rate_limit_per_sec: 20.0,
  security: {
    block_private_connector_targets: false,
    csp: null,
    default_session_visibility: "public",
    dev_mode_acknowledged: false,
    egress_proxy_url: null,
    hsts: null,
    mode: "strict",
    permissions_policy: null,
    referrer_policy: null,
    ushell_block_private_addresses: false,
    x_content_type_options: null,
    x_frame_options: null,
  },
  server: {
    allowed_origins: [],
    host: "127.0.0.1",
    max_sessions: null,
    node_id: "default",
    port: 8780,
    public_base_url: "http://127.0.0.1:8780",
    title: "provide-uterm-server",
  },
  session_idle_timeout_s: 0,
  session_persistence: {
    persist_capture: false,
    previous_keep_days: defaults.PREVIOUS_KEEP_DAYS,
    previous_scrollback_lines: defaults.PREVIOUS_SCROLLBACK_LINES,
    state_dir: null,
  },
  session_retention_s: 0,
  sessions: [
    {
      auto_start: true,
      auto_transfer_idle_s: 30,
      connector_config: {},
      connector_type: "shell",
      display_name: "ushell",
      ephemeral: false,
      input_mode: "open",
      keystroke_queue: "display",
      keystroke_replay_confirm: true,
      owner: null,
      presence: false,
      recording_enabled: null,
      session_id: "provide-shell",
      tags: ["shell", "reference"],
      tenant_id: null,
      visibility: "public",
    },
  ],
  tunnel: {
    cookie_samesite: "lax",
    cookie_secure: true,
    ip_binding: false,
    token_transport: "cookie",
    token_ttl_s: 3600,
  },
  ui: {
    app_path: "/app",
    assets_path: "/_terminal",
    fitaddon_cdn: "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0",
    fitaddon_cdn_integrity: "",
    fonts_cdn: "https://fonts.googleapis.com/css2?family=Fira+Code:wght@400;700&display=swap",
    xterm_cdn: "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0",
    xterm_cdn_integrity: "",
  },
  webhooks: {
    allow_loopback_destinations: false,
  },
  worker_frame_on_invalid: "drop",
});

/** Freeze a document and everything under it. */
function deepFreeze<T>(value: T): T {
  if (typeof value === "object" && value !== null) {
    for (const inner of Object.values(value)) {
      deepFreeze(inner);
    }
    Object.freeze(value);
  }
  return value;
}

/** The sections a document may write as tables. */
export const SERVER_CONFIG_SECTIONS: readonly string[] = [
  "audit",
  "auth",
  "control_plane",
  "governance",
  "pam",
  "profiles",
  "recording",
  "security",
  "server",
  "session_persistence",
  "tunnel",
  "ui",
  "webhooks",
];

/** The values that sit at the top level beside them. */
export const SERVER_CONFIG_TOP_LEVEL: readonly string[] = [
  "allow_stale_owner_role_resume",
  "browser_rate_limit_per_sec",
  "environment",
  "fanout_allow_unknown_members",
  "join_screen_timeout",
  "max_connections_per_principal",
  "max_workers",
  "rest_acquire_rate_limit_per_sec",
  "rest_send_rate_limit_per_sec",
  "session_idle_timeout_s",
  "session_retention_s",
  "worker_frame_on_invalid",
];
