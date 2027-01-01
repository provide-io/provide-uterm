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
 * * **applied**: the server acts on it;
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
}

const applied = (reason: string): SettingSupport => ({ handling: "applied", reason });
const refused = (reason: string): SettingSupport => ({ handling: "refused", reason });
const warned = (reason: string): SettingSupport => ({ handling: "warned", reason });

// Reasons that several settings share.
const PROXY_HEADER = "the header a trusted proxy names it in, with auth.mode='header'";
const PROXY_COOKIE = "the cookie that names it where no proxy did, with auth.mode='header'";
const RESPONSE_HEADER = "the header of that name on every response";

/** Every setting, by the name an operator writes it under. */
export const SETTING_SUPPORT: Readonly<Record<string, SettingSupport>> = {
  environment: applied("whether an identity provider's unsigned answers are refused"),

  "server.host": applied("where it listens, and what auth.mode='dev_token' and security.mode='dev' are judged by"),
  "server.port": applied("where it listens"),
  "server.public_base_url": applied("where the links to a tunnel lead"),
  "server.title": applied("the title of the dashboard and the connect page"),
  "server.node_id": applied("what the registry knows this server by"),
  "server.allowed_origins": applied("the pages that may open a WebSocket, besides its own"),
  "server.max_sessions": applied("how many sessions there may be when another is asked for"),

  "auth.mode": applied("how a caller is authenticated"),
  "auth.principal_header": applied(PROXY_HEADER),
  "auth.role_header": applied(PROXY_HEADER),
  "auth.tenant_header": applied(PROXY_HEADER),
  "auth.principal_cookie": applied(PROXY_COOKIE),
  "auth.role_cookie": applied(PROXY_COOKIE),
  "auth.tenant_cookie": applied(PROXY_COOKIE),
  "auth.surface_cookie": applied("the cookie that says which side of the interface a page is"),
  "auth.token_cookie": applied("the cookie a browser may bring its token in"),
  "auth.jwt_issuer": applied("the issuer a token has to name"),
  "auth.jwt_audience": applied("the audience a token has to name"),
  "auth.jwt_jwks_url": applied("where an issuer publishes the keys it signs tokens with"),
  "auth.jwt_default_role": applied("the role of a caller whose token names none"),
  "auth.cf_access_team_domain": applied("whose Cloudflare Access issues the tokens"),
  "auth.jwt_public_key_pem": applied("the secret or public key tokens are verified with"),
  "auth.jwt_algorithms": applied("the algorithms a token may be signed with"),
  "auth.clock_skew_seconds": applied("how far a token's times may be off"),
  "auth.jwt_roles_claim": applied("where a token names its roles"),
  "auth.jwt_scopes_claim": applied("where a token names its scopes"),
  "auth.jwt_tenant_claim": applied("where a token names its tenant"),
  "auth.worker_bearer_token": applied("what a worker has to connect with"),
  "auth.api_keys_enabled": applied("whether there are API keys"),
  "auth.header_mode_acknowledged": applied("whether auth.mode='header' is meant"),
  "auth.require_jwt_in_production": applied(
    "holds the token secret to the reference's floor on a loopback address too",
  ),
  "auth.trusted_proxy_ips": applied("whose identity headers are believed, with auth.mode='header'"),
  "auth.identity_provider": applied("who says who a caller is"),
  "auth.delegate_roles": applied("which role of a caller the policy webhook is told"),
  "auth.webhook_idp_url": applied("the service that says who a caller is"),
  "auth.webhook_idp_secret": applied("signs what that service is asked and what it answers"),
  "auth.webhook_idp_timeout_s": applied("how long that service has"),
  "auth.webhook_idp_require_signed_response": applied("whether its answers have to be signed"),
  "auth.webhook_idp_require_response_nonce": applied("whether its answers have to repeat the nonce of the question"),
  "auth.webhook_idp_forward_headers": applied("which other headers it is shown"),
  "auth.webhook_idp_forward_cookies": applied("which other cookies it is shown"),
  "auth.allow_adhoc_browser_observers": applied(
    "whether others than a global admin may watch a worker that has no session",
  ),
  "auth.gateways": applied("which SSH gateways people may log in through"),
  "auth.ssh_key_max_idle_days": applied("how long the SSH keys of somebody who stays away are good"),

  "control_plane.backend": applied("whether resume tokens are there after a restart"),
  "control_plane.database_url": applied("the file they are in"),
  "control_plane.reap_interval_s": applied("how often what is out of date is dropped from it"),
  "control_plane.reap_retention_s": applied("how long it is kept before"),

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
  "recording.retention_s": applied("how old a recording gets"),
  "recording.control_channel_mode": applied("whether raw frames are recorded"),
  "recording.redact_sensitive": applied("whether credentials are taken out of a recording"),
  "recording.store_type": applied("where recordings go"),
  "recording.webhook_url": applied("the service that keeps the recordings"),
  "recording.webhook_secret": applied("the bearer token that service is shown"),
  "recording.webhook_timeout_s": applied("how long that service has to answer"),
  "recording.flush_interval_s": applied("how long an event may wait to be written"),
  "recording.flush_batch_size": applied("how many events may wait to be written"),
  "recording.screen_interval_s": applied("how often a changing screen is recorded that nobody reads"),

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
  "security.ushell_block_private_addresses": applied("which addresses the commands of ushell may ask"),
  "security.default_session_visibility": applied("who may see a session that was made without saying"),
  "security.egress_proxy_url": applied("what webhooks and key sets are reached through"),

  "tunnel.token_ttl_s": applied("how long the links to a tunnel are good"),
  "tunnel.token_transport": warned("a link always leaves its token in a cookie"),
  "tunnel.cookie_secure": applied("whether the cookie of a link is for encrypted connections only"),
  "tunnel.cookie_samesite": applied("whether other sites' pages send the cookie of a link"),
  "tunnel.ip_binding": applied("whether a link is good only where its tunnel was made"),

  "webhooks.allow_loopback_destinations": applied(
    "whether session webhooks may go to this machine when others can reach the server",
  ),

  "session_persistence.persist_capture": applied("whether captured sessions are there again after a restart"),
  "session_persistence.previous_keep_days": applied("how long what a captured session showed last is kept"),
  "session_persistence.previous_scrollback_lines": applied("how much of what scrolled off is kept with it"),
  "session_persistence.state_dir": applied("where both are kept"),

  "pam.notify_socket": applied("where this machine's logins are told of"),
  "pam.mode": applied("whether a session is the login's own terminal or a shell beside it"),
  "pam.auto_session": applied("whether a login gets a shell beside it, which only the server's own account can"),
  "pam.auto_session_command": applied("what that shell is"),
  "pam.relay_url": applied("the server that logins are passed on to"),
  "pam.relay_token": applied("what that server knows this one by"),
  "pam.capture_socket_dir": applied("where the sockets of captured logins may be"),
  "pam.capture_owner": applied("whose the session of a captured login is"),
  "pam.capture_owner_hook_url": applied("the service that is asked for the owner"),
  "pam.capture_owner_hook_secret": applied("what that is signed with"),
  "pam.tenant_id": applied("the tenant that the sessions of logins belong to"),
  "pam.capture_owner_hook_timeout_s": applied("how long that service may take"),
  "pam.require_peer_uids": refused("the runtime does not say which user is at the other end of a socket"),
  "pam.capture_socket_mode": applied("who may connect to the sockets that captured logins write to"),

  "governance.output_policy": applied("what each reader may see"),
  "governance.output_policy_webhook_url": applied("where to ask for output rules"),
  "governance.output_policy_webhook_secret": applied("how output decisions are signed"),
  "governance.output_policy_webhook_timeout_s": applied("how long to wait for output rules"),
  "governance.policy_webhook_url": applied("who is asked before the holder of a lease types"),
  "governance.policy_webhook_secret": applied("what the policy webhook's answers are signed with"),
  "governance.policy_webhook_timeout_s": applied("how long the policy webhook may take"),
  "governance.discovery_provider": applied("whether the registry is told: with webhook alone"),
  "governance.registry_webhook_url": applied("which registry is told that this server is alive"),
  "governance.registry_webhook_secret": applied("shown to the registry"),
  "governance.registry_webhook_interval_s": applied("how often the registry is told"),
  "governance.authz_webhook_url": applied("who decides what callers may do"),
  "governance.authz_webhook_secret": applied("signs what that service is asked and what it answers"),
  "governance.authz_webhook_timeout_s": applied("how long that service has"),
  "governance.behavioral_audit_url": applied("who is asked whether each browser types like a person"),
  "governance.behavioral_audit_secret": applied("signs what that service is asked and what it answers"),
  "governance.behavioral_audit_interval_s": applied("how often it is asked"),
  "governance.behavioral_max_cps": applied("the threshold it is told"),
  "governance.behavioral_min_jitter": applied("the threshold it is told"),
  "governance.behavioral_fail_open": applied("whether a browser stays when there is no answer"),
  "governance.telemetry_webhook_url": applied("who is told what happens to sessions"),
  "governance.telemetry_webhook_secret": applied("signs what that service is told"),
  "governance.telemetry_webhook_timeout_s": applied("how long that service has"),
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
  "sessions.tenant_id": applied("the tenant it belongs to"),
  "sessions.visibility": applied("who may see it"),
  "sessions.ephemeral": applied("whether it goes with its last browser"),
  "sessions.presence": applied("whether browsers meet one another"),
  "sessions.auto_transfer_idle_s": applied("how long a waiting browser waits for an idle turn"),
  "sessions.keystroke_queue": applied("whether a waiting browser displays or replays its own keys"),
  "sessions.keystroke_replay_confirm": applied("whether a browser asks before replaying keys"),

  graphical_targets: applied("the consoles that are there from the start"),

  session_idle_timeout_s: applied("how long a session nobody watches may be silent"),
  session_retention_s: applied("how long a stopped session is kept"),
  browser_rate_limit_per_sec: applied("how much one browser may type"),
  rest_acquire_rate_limit_per_sec: applied("how many leases one address may ask for"),
  rest_send_rate_limit_per_sec: applied("how much one address may type"),
  join_screen_timeout: applied("what to do when a worker has not answered a viewer’s request for its screen"),
  worker_frame_on_invalid: applied("whether a worker may stay that sent a frame which is none"),
  max_connections_per_principal: applied("how many browsers the hub holds for one principal"),
  allow_stale_owner_role_resume: applied("whether a role comes back although the hijack is another's"),
  max_workers: applied("how many sessions the hub holds"),
};
