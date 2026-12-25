//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What this server does with each setting of the shared configuration.
 *
 * One document configures every port, and this one serves less than the
 * reference. So that no setting is accepted and quietly ignored, each has one
 * of three answers here:
 *
 * * **applied**: the server acts on it, for the values in `values` when only
 *   some of them are served;
 * * **refused**: ignoring it would leave a protection off or lose data that
 *   somebody believes is on or kept, so any value but the default stops the
 *   server;
 * * **warned**: ignoring it is harmless, and starting says that it has no
 *   effect.
 *
 * `[[graphical_targets]]` is one row and not twelve: a field of it says what
 * the console is, and `graphical/seed.test.ts` holds each of them.
 */

/** What becomes of a setting. */
export type SettingHandling = "applied" | "refused" | "warned";

/** One setting's answer. */
export interface SettingSupport {
  handling: SettingHandling;
  /** What it does here, or why it does nothing. Read by an operator, after the setting's name. */
  reason: string;
  /** The values that are served, when an applied setting takes others too. */
  values?: readonly string[];
}

const applied = (reason: string, values?: readonly string[]): SettingSupport => ({
  handling: "applied",
  reason,
  ...(values === undefined ? {} : { values }),
});
const refused = (reason: string): SettingSupport => ({ handling: "refused", reason });
const warned = (reason: string): SettingSupport => ({ handling: "warned", reason });

// Reasons that several settings share.
const NO_HEADER_AUTH = "it does not serve auth.mode='header'";
const NO_COOKIES = "of all cookies it reads auth.token_cookie only";
const NO_WEBHOOK_IDP = "it does not serve auth.identity_provider='webhook'";
const NO_TUNNELS = "it serves no tunnel sharing";
const NO_PAM = "it serves no PAM integration";
const NO_CAPTURE = "it keeps no captured sessions";
const RESPONSE_HEADER = "the header of that name on every response";

/** Every setting, by the name an operator writes it under. */
export const SETTING_SUPPORT: Readonly<Record<string, SettingSupport>> = {
  environment: warned("it changes only the reference's posture report, which this server does not serve"),

  "server.host": applied("where it listens, and what auth.mode='dev_token' and security.mode='dev' are judged by"),
  "server.port": applied("where it listens"),
  "server.public_base_url": warned("it hands out no links"),
  "server.title": applied("the title of the dashboard and the connect page"),
  "server.node_id": warned("it announces itself to no registry"),
  "server.allowed_origins": applied("the pages that may open a WebSocket, besides its own"),
  "server.max_sessions": applied("how many sessions there may be when another is asked for"),

  "auth.mode": applied("how a caller is authenticated", ["dev_token", "jwt"]),
  "auth.principal_header": warned(NO_HEADER_AUTH),
  "auth.role_header": warned(NO_HEADER_AUTH),
  "auth.tenant_header": warned(NO_HEADER_AUTH),
  "auth.principal_cookie": applied("the cookie that names who a page is for"),
  "auth.role_cookie": warned(NO_COOKIES),
  "auth.tenant_cookie": warned(NO_COOKIES),
  "auth.surface_cookie": applied("the cookie that says which side of the interface a page is"),
  "auth.token_cookie": applied("the cookie a browser may bring its token in"),
  "auth.jwt_issuer": applied("the issuer a token has to name"),
  "auth.jwt_audience": applied("the audience a token has to name"),
  "auth.jwt_jwks_url": refused("it verifies tokens with auth.jwt_public_key_pem only and fetches no key set"),
  "auth.jwt_default_role": applied("the role of a caller whose token names none"),
  "auth.cf_access_team_domain": refused("Cloudflare Access signs with a key set, which it does not fetch"),
  "auth.jwt_public_key_pem": applied("the HS256 secret tokens are verified with"),
  "auth.jwt_algorithms": refused("it verifies HS256 only"),
  "auth.clock_skew_seconds": applied("how far a token's times may be off"),
  "auth.jwt_roles_claim": applied("where a token names its roles"),
  "auth.jwt_scopes_claim": applied("where a token names its scopes"),
  "auth.jwt_tenant_claim": warned("no route it serves belongs to a tenant"),
  "auth.worker_bearer_token": applied("what a worker has to connect with"),
  "auth.api_keys_enabled": warned("it accepts no API key"),
  "auth.header_mode_acknowledged": warned(NO_HEADER_AUTH),
  "auth.require_jwt_in_production": applied(
    "holds the token secret to the reference's floor on a loopback address too",
  ),
  "auth.trusted_proxy_ips": warned(NO_HEADER_AUTH),
  "auth.upstream_proxy_secret": warned("nothing it serves is signed by an upstream proxy"),
  "auth.require_upstream_proxy_secret": refused("it checks no upstream proxy's signature"),
  "auth.identity_provider": refused("it asks no external identity provider"),
  "auth.delegate_roles": refused("it always takes a caller's roles as the token names them"),
  "auth.webhook_idp_url": warned(NO_WEBHOOK_IDP),
  "auth.webhook_idp_secret": warned(NO_WEBHOOK_IDP),
  "auth.webhook_idp_timeout_s": warned(NO_WEBHOOK_IDP),
  "auth.webhook_idp_require_signed_response": warned(NO_WEBHOOK_IDP),
  "auth.webhook_idp_require_response_nonce": warned(NO_WEBHOOK_IDP),
  "auth.webhook_idp_forward_headers": warned(NO_WEBHOOK_IDP),
  "auth.webhook_idp_forward_cookies": warned(NO_WEBHOOK_IDP),
  "auth.allow_adhoc_browser_observers": applied(
    "whether others than a global admin may watch a worker that has no session",
  ),

  "control_plane.backend": refused("it keeps its state in memory only, so nothing would be stored"),
  "control_plane.database_url": warned("it keeps its state in memory only"),
  "control_plane.reap_interval_s": warned("it keeps nothing that has to be reaped"),
  "control_plane.reap_retention_s": warned("it keeps nothing that has to be reaped"),

  "ui.app_path": applied("where the pages are"),
  "ui.assets_path": applied("where the frontend's files are"),
  "ui.xterm_cdn": applied("where a page loads xterm.js from"),
  "ui.fitaddon_cdn": applied("where a page loads the fit add-on from"),
  "ui.fonts_cdn": applied("where a page loads its font from"),
  "ui.xterm_cdn_integrity": applied("the hash xterm.js must have"),
  "ui.fitaddon_cdn_integrity": applied("the hash the fit add-on must have"),

  "recording.enabled_by_default": applied("whether a session that does not say records"),
  "recording.directory": applied("where the local store writes"),
  "recording.max_bytes": applied("where a recording stops"),
  "recording.retention_s": refused("it deletes no old recording"),
  "recording.control_channel_mode": applied("whether raw frames are recorded"),
  "recording.redact_sensitive": applied("whether credentials are taken out of a recording"),
  "recording.store_type": applied("where recordings go", ["local", "memory", "null"]),
  "recording.webhook_url": warned("it does not serve recording.store_type='webhook'"),
  "recording.webhook_secret": warned("it does not serve recording.store_type='webhook'"),
  "recording.webhook_timeout_s": warned("it does not serve recording.store_type='webhook'"),
  "recording.flush_interval_s": applied("how long an event may wait to be written"),
  "recording.flush_batch_size": applied("how many events may wait to be written"),
  "recording.screen_interval_s": refused("it records the screens a session sends and samples none in between"),

  "profiles.directory": applied("where the connection profiles are kept"),

  "security.mode": applied("which response headers are the default"),
  "security.dev_mode_acknowledged": applied("lets security.mode='dev' serve an address that is not loopback"),
  "security.csp": applied(RESPONSE_HEADER),
  "security.hsts": applied(RESPONSE_HEADER),
  "security.x_frame_options": applied(RESPONSE_HEADER),
  "security.x_content_type_options": applied(RESPONSE_HEADER),
  "security.referrer_policy": applied(RESPONSE_HEADER),
  "security.permissions_policy": applied(RESPONSE_HEADER),
  "security.block_private_connector_targets": applied("which addresses a session may connect to"),
  "security.metrics_require_auth": warned("it serves no metrics route"),
  "security.default_session_visibility": applied("who may see a session that was made without saying"),
  "security.egress_proxy_url": applied("what the policy webhook and the session webhooks are reached through"),

  "tunnel.token_ttl_s": warned(NO_TUNNELS),
  "tunnel.token_transport": warned(NO_TUNNELS),
  "tunnel.cookie_secure": warned(NO_TUNNELS),
  "tunnel.cookie_samesite": warned(NO_TUNNELS),
  "tunnel.ip_binding": warned(NO_TUNNELS),

  "webhooks.allow_loopback_destinations": applied(
    "whether session webhooks may go to this machine when others can reach the server",
  ),

  "session_persistence.persist_capture": refused(NO_CAPTURE),
  "session_persistence.previous_keep_days": refused(NO_CAPTURE),
  "session_persistence.previous_scrollback_lines": warned(NO_CAPTURE),
  "session_persistence.state_dir": warned(NO_CAPTURE),

  "pam.notify_socket": refused("it listens for no logins, so none would be captured"),
  "pam.mode": warned(NO_PAM),
  "pam.auto_session": warned(NO_PAM),
  "pam.auto_session_command": warned(NO_PAM),
  "pam.relay_url": warned(NO_PAM),
  "pam.relay_token": warned(NO_PAM),
  "pam.capture_socket_dir": warned(NO_PAM),
  "pam.capture_owner": warned(NO_PAM),
  "pam.capture_owner_hook_url": warned(NO_PAM),
  "pam.capture_owner_hook_secret": warned(NO_PAM),
  "pam.capture_owner_hook_timeout_s": warned(NO_PAM),
  "pam.require_peer_uids": warned(NO_PAM),
  "pam.capture_socket_mode": warned(NO_PAM),

  "governance.policy_webhook_url": applied("who is asked before the holder of a lease types"),
  "governance.policy_webhook_secret": applied("what the policy webhook's answers are signed with"),
  "governance.policy_webhook_timeout_s": applied("how long the policy webhook may take"),
  "governance.discovery_provider": warned("it announces itself to no registry"),
  "governance.registry_webhook_url": refused("it announces itself to no registry"),
  "governance.registry_webhook_secret": warned("it announces itself to no registry"),
  "governance.registry_webhook_interval_s": warned("it announces itself to no registry"),
  "governance.authz_webhook_url": refused("it decides who may do what by itself and asks nobody"),
  "governance.authz_webhook_secret": warned("it asks no authorization webhook"),
  "governance.authz_webhook_timeout_s": warned("it asks no authorization webhook"),
  "governance.behavioral_audit_url": refused("it audits nobody's behavior"),
  "governance.behavioral_audit_secret": warned("it asks no behavioral audit webhook"),
  "governance.behavioral_audit_interval_s": warned("it asks no behavioral audit webhook"),
  "governance.behavioral_max_cps": warned("it asks no behavioral audit webhook"),
  "governance.behavioral_min_jitter": warned("it asks no behavioral audit webhook"),
  "governance.behavioral_fail_open": warned("it asks no behavioral audit webhook"),
  "governance.telemetry_webhook_url": refused("it sends no telemetry"),
  "governance.telemetry_webhook_secret": warned("it sends no telemetry"),
  "governance.telemetry_webhook_timeout_s": warned("it sends no telemetry"),
  "governance.external_connectors": warned("the program that starts the server registers connectors"),

  "audit.chain_enabled": applied("whether what is done is written to a chain of records as well"),
  "audit.chain_file": applied("the file of that chain"),

  fanout_allow_unknown_members: applied("whether a group may hold sessions that are not there"),

  "sessions.session_id": applied("what the session is called"),
  "sessions.display_name": applied("what a reader is shown"),
  "sessions.connector_type": applied("what the session runs"),
  "sessions.connector_config": applied("what its connector is built with"),
  "sessions.input_mode": applied("whether typing needs a lease"),
  "sessions.auto_start": applied("whether it starts with the server"),
  "sessions.tags": applied("what it is listed under"),
  "sessions.recording_enabled": applied("whether it records"),
  "sessions.created_at": applied("when it was made"),
  "sessions.owner": applied("whose it is"),
  "sessions.visibility": applied("who may see it"),
  "sessions.ephemeral": applied("whether it goes with its last browser"),
  "sessions.presence": warned("every session shows who is in it"),
  "sessions.auto_transfer_idle_s": warned("it is 30 seconds for every session"),
  "sessions.keystroke_queue": warned("queued keys are shown and not typed, in every session"),

  graphical_targets: applied("the consoles that are there from the start"),

  session_idle_timeout_s: refused("it disconnects no idle session"),
  session_retention_s: warned("it removes a stopped session only when it is asked to"),
  browser_rate_limit_per_sec: applied("how much one browser may type"),
  rest_acquire_rate_limit_per_sec: applied("how many leases one address may ask for"),
  rest_send_rate_limit_per_sec: applied("how much one address may type"),
  worker_frame_on_invalid: applied("whether a worker may stay that sent a frame which is none"),
  max_connections_per_principal: applied("how many browsers the hub holds for one principal"),
  allow_stale_owner_role_resume: applied("whether a role comes back although the hijack is another's"),
  max_workers: applied("how many sessions the hub holds"),
};
