//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

// settingHandling is what becomes of a setting.
type settingHandling string

const (
	// settingApplied is one that the server acts on.
	settingApplied settingHandling = "applied"
	// settingWarned is one that is harmless to go without. Starting says that it
	// has no effect.
	settingWarned settingHandling = "warned"
)

// settingSupport is what this server does with a setting: which of the two, and
// what for, or why not. The reason is read by an operator, after the name.
type settingSupport struct {
	handling settingHandling
	reason   string
}

func applied(reason string) settingSupport       { return settingSupport{settingApplied, reason} }
func withoutEffect(reason string) settingSupport { return settingSupport{settingWarned, reason} }
func responseHeader(name string) settingSupport {
	return applied("the " + name + " header of every response")
}

// settingSupports is what this server does with each setting of the
// configuration, by the name an operator writes it under. One document
// configures every port, so that none may be accepted and quietly ignored: a
// setting that the schema gains and this does not name fails a test.
var settingSupports = map[string]settingSupport{
	"environment": applied("whether the startup checks are those for production"),

	"server.host":            applied("the address it listens on"),
	"server.port":            applied("the port it listens on"),
	"server.public_base_url": applied("where the links it hands out lead"),
	"server.title":           applied("what its pages are called"),
	"server.node_id":         applied("what it is called in the registry of nodes"),
	"server.allowed_origins": applied("which sites may call it from a browser"),
	"server.max_sessions":    applied("how many sessions may be made"),

	"auth.mode":                                applied("how a caller is authenticated"),
	"auth.principal_header":                    applied("where a proxy names the caller"),
	"auth.role_header":                         applied("where a proxy names the caller's roles"),
	"auth.tenant_header":                       applied("where a proxy names the caller's tenant"),
	"auth.principal_cookie":                    applied("the cookie that names the caller"),
	"auth.role_cookie":                         applied("the cookie that names the caller's roles"),
	"auth.tenant_cookie":                       applied("the cookie that names the caller's tenant"),
	"auth.surface_cookie":                      applied("the cookie that names the page a browser is on"),
	"auth.token_cookie":                        applied("the cookie that holds a token"),
	"auth.jwt_issuer":                          applied("the issuer a token has to name"),
	"auth.jwt_audience":                        applied("the audience a token has to name"),
	"auth.jwt_jwks_url":                        applied("where the keys tokens are verified with are fetched"),
	"auth.jwt_public_key_pem":                  applied("the key tokens are verified with"),
	"auth.jwt_algorithms":                      applied("how a token may be signed"),
	"auth.clock_skew_seconds":                  applied("how far a token's times may be off"),
	"auth.jwt_roles_claim":                     applied("where a token names its roles"),
	"auth.jwt_scopes_claim":                    applied("where a token names its scopes"),
	"auth.jwt_tenant_claim":                    applied("where a token names its tenant"),
	"auth.jwt_default_role":                    applied("the role of a caller whose token names none"),
	"auth.cf_access_team_domain":               applied("the issuer and the keys of Cloudflare Access"),
	"auth.worker_bearer_token":                 applied("what a worker has to bring"),
	"auth.api_keys_enabled":                    applied("whether an API key is accepted"),
	"auth.header_mode_acknowledged":            applied("lets auth.mode='header' start"),
	"auth.require_jwt_in_production":           applied("holds the server to signed tokens in production"),
	"auth.trusted_proxy_ips":                   applied("whose headers name a caller"),
	"auth.identity_provider":                   applied("who says who a caller is"),
	"auth.delegate_roles":                      applied("whether a caller's roles are those of his token"),
	"auth.webhook_idp_url":                     applied("the identity webhook"),
	"auth.webhook_idp_secret":                  applied("what the identity webhook's messages are signed with"),
	"auth.webhook_idp_timeout_s":               applied("how long the identity webhook may take"),
	"auth.webhook_idp_require_signed_response": applied("whether the identity webhook has to sign its answer"),
	"auth.webhook_idp_require_response_nonce":  applied("whether the identity webhook has to repeat the nonce"),
	"auth.webhook_idp_forward_headers":         applied("which headers the identity webhook is told"),
	"auth.webhook_idp_forward_cookies":         applied("which cookies the identity webhook is told"),
	"auth.allow_adhoc_browser_observers":       applied("whether a session nobody defined may be watched"),
	"auth.gateways":                            applied("the SSH gateways that people may log in through"),
	"auth.ssh_key_max_idle_days":               applied("how long the SSH keys of somebody who does not sign in are good"),

	"control_plane.backend":          applied("where its state is kept"),
	"control_plane.database_url":     applied("the database its state is kept in"),
	"control_plane.reap_interval_s":  applied("how often ended rows are deleted"),
	"control_plane.reap_retention_s": applied("how long ended rows are kept"),

	"ui.app_path":               applied("where its pages are"),
	"ui.assets_path":            applied("where what its pages load is"),
	"ui.xterm_cdn":              applied("where its pages load xterm.js from"),
	"ui.fitaddon_cdn":           applied("where its pages load the fit addon from"),
	"ui.fonts_cdn":              applied("where its pages load their fonts from"),
	"ui.xterm_cdn_integrity":    applied("the hash xterm.js has to have"),
	"ui.fitaddon_cdn_integrity": applied("the hash the fit addon has to have"),

	"recording.enabled_by_default":   applied("whether a session that does not say records"),
	"recording.directory":            applied("where the local store writes"),
	"recording.max_bytes":            applied("where a recording stops"),
	"recording.retention_s":          applied("how long a recording is kept"),
	"recording.control_channel_mode": applied("whether raw frames are recorded"),
	"recording.redact_sensitive":     applied("whether credentials are taken out of a recording"),
	"recording.store_type":           applied("where recordings go"),
	"recording.webhook_url":          applied("the webhook recordings go to"),
	"recording.webhook_secret":       applied("what the recording webhook's messages are signed with"),
	"recording.webhook_timeout_s":    applied("how long the recording webhook may take"),
	"recording.flush_interval_s":     applied("how long an event may wait to be written"),
	"recording.flush_batch_size":     applied("how many events may wait to be written"),
	"recording.screen_interval_s":    applied("how often a changing screen is recorded"),

	"profiles.directory": applied("where connection profiles are kept"),

	"security.mode":                            applied("which response headers are the default"),
	"security.dev_mode_acknowledged":           applied("lets security.mode='dev' start"),
	"security.csp":                             responseHeader("Content-Security-Policy"),
	"security.hsts":                            responseHeader("Strict-Transport-Security"),
	"security.x_frame_options":                 responseHeader("X-Frame-Options"),
	"security.x_content_type_options":          responseHeader("X-Content-Type-Options"),
	"security.referrer_policy":                 responseHeader("Referrer-Policy"),
	"security.permissions_policy":              responseHeader("Permissions-Policy"),
	"security.block_private_connector_targets": applied("which addresses a session may connect to"),
	"security.ushell_block_private_addresses":  applied("which addresses the commands of ushell may reach"),
	"security.default_session_visibility":      applied("who may see a session that does not say"),
	"security.egress_proxy_url":                applied("what its webhooks are reached through"),

	"tunnel.token_ttl_s":     applied("how long a share is good for"),
	"tunnel.token_transport": withoutEffect("a share's token is only ever taken from its cookie"),
	"tunnel.cookie_secure":   applied("whether a share's cookie is for TLS only"),
	"tunnel.cookie_samesite": applied("which sites a share's cookie is sent from"),
	"tunnel.ip_binding":      applied("whether a share is good at one address only"),

	"webhooks.allow_loopback_destinations": applied("whether a session's webhook may be on this machine"),

	"session_persistence.persist_capture":           applied("whether captured sessions outlive a restart"),
	"session_persistence.previous_keep_days":        applied("how long an ended captured session is shown"),
	"session_persistence.previous_scrollback_lines": applied("how much of an ended captured session is kept"),
	"session_persistence.state_dir":                 applied("where captured sessions are kept"),

	"pam.notify_socket":                applied("where it hears of logins"),
	"pam.mode":                         applied("whether logins are captured"),
	"pam.auto_session":                 applied("whether a login that is not captured gets a session"),
	"pam.auto_session_command":         applied("the program of such a session"),
	"pam.relay_url":                    applied("the server it hands logins on to"),
	"pam.relay_token":                  applied("what it brings to that server"),
	"pam.capture_socket_dir":           applied("where a capture socket may be"),
	"pam.require_peer_uids":            applied("who may tell it of logins"),
	"pam.capture_socket_mode":          applied("who may connect to a capture socket"),
	"pam.capture_owner":                applied("how the owner of a login's session is found"),
	"pam.tenant_id":                    applied("which tenant the sessions of logins are of"),
	"pam.capture_owner_hook_url":       applied("the webhook that is asked for an owner"),
	"pam.capture_owner_hook_secret":    applied("what the owner webhook's messages are signed with"),
	"pam.capture_owner_hook_timeout_s": applied("how long the owner webhook may take"),

	"governance.output_policy":                   applied("what each reader may see"),
	"governance.output_policy_webhook_url":       applied("where to ask for output rules"),
	"governance.output_policy_webhook_secret":    applied("how output decisions are signed"),
	"governance.output_policy_webhook_timeout_s": applied("how long to wait for output rules"),
	"governance.policy_webhook_url":              applied("who is asked before the holder of a lease types"),
	"governance.policy_webhook_secret":           applied("what the policy webhook's messages are signed with"),
	"governance.policy_webhook_timeout_s":        applied("how long the policy webhook may take"),
	"governance.discovery_provider":              applied("how it makes itself known"),
	"governance.registry_webhook_url":            applied("the registry it announces itself to"),
	"governance.registry_webhook_secret":         applied("the bearer token that its announcements are sent with"),
	"governance.registry_webhook_interval_s":     applied("how often it announces itself"),
	"governance.authz_webhook_url":               applied("who is asked what a caller may do"),
	"governance.authz_webhook_secret":            applied("what the authorization webhook's messages are signed with"),
	"governance.authz_webhook_timeout_s":         applied("how long the authorization webhook may take"),
	"governance.behavioral_audit_url":            applied("who is asked whether a browser may stay"),
	"governance.behavioral_audit_secret":         applied("what the behavioral webhook's messages are signed with"),
	"governance.behavioral_audit_interval_s":     applied("how often the behavioral webhook is asked"),
	"governance.behavioral_max_cps":              applied("how fast a person may type"),
	"governance.behavioral_min_jitter":           applied("how evenly a person may type"),
	"governance.behavioral_fail_open":            applied("whether a browser stays when the behavioral webhook fails"),
	"governance.telemetry_webhook_url":           applied("where events are sent"),
	"governance.telemetry_webhook_secret":        applied("what the telemetry webhook's messages are signed with"),
	"governance.telemetry_webhook_timeout_s":     applied("how long the telemetry webhook may take"),
	"governance.external_connectors":             withoutEffect("they are Python modules, and it has the connectors it is built with"),

	"audit.chain_enabled": applied("whether it keeps an audit log"),
	"audit.chain_file":    applied("where the audit log is"),

	"fanout_allow_unknown_members": applied("whether a group may name a session that is not there"),

	"sessions.session_id":               applied("what the session is called"),
	"sessions.display_name":             applied("what a reader is shown"),
	"sessions.connector_type":           applied("what the session runs"),
	"sessions.connector_config":         applied("what its connector is built with"),
	"sessions.input_mode":               applied("whether typing needs a lease"),
	"sessions.auto_start":               applied("whether it starts with the server"),
	"sessions.tags":                     applied("what it is listed under"),
	"sessions.recording_enabled":        applied("whether it records"),
	"sessions.created_at":               applied("when it was made"),
	"sessions.owner":                    applied("whose it is"),
	"sessions.tenant_id":                applied("which tenant it is of"),
	"sessions.visibility":               applied("who may see it"),
	"sessions.ephemeral":                applied("whether it goes when nobody is left in it"),
	"sessions.presence":                 applied("whether participants can see one another"),
	"sessions.auto_transfer_idle_s":     applied("how long an idle participant can keep control while others wait"),
	"sessions.keystroke_queue":          applied("whether the sender gets a display or replay when granted control"),
	"sessions.keystroke_replay_confirm": applied("whether the sender confirms replay before submitting queued keys"),

	"graphical_targets.target_id":      applied("what the console is called in a request"),
	"graphical_targets.tenant_id":      applied("whose tenant's it is"),
	"graphical_targets.protocol":       applied("how it is spoken to"),
	"graphical_targets.target_address": applied("where it is"),
	"graphical_targets.vm_name":        applied("which machine it is of"),
	"graphical_targets.name":           applied("what a reader is shown"),
	"graphical_targets.description":    withoutEffect("nothing shows it"),
	"graphical_targets.enabled":        applied("whether it is there"),
	"graphical_targets.width":          applied("how wide it is until it says"),
	"graphical_targets.height":         applied("how high it is until it says"),
	"graphical_targets.is_static":      withoutEffect("a configured console is always static"),
	"graphical_targets.config":         applied("what its protocol needs"),

	"session_idle_timeout_s":          applied("when an idle worker is disconnected"),
	"session_retention_s":             applied("how long a stopped session is kept"),
	"browser_rate_limit_per_sec":      applied("how fast a browser may send"),
	"rest_acquire_rate_limit_per_sec": applied("how many leases one address may ask for"),
	"rest_send_rate_limit_per_sec":    applied("how much one address may type"),
	"join_screen_timeout":             applied("what to do when a worker takes five seconds to answer a joining viewer"),
	"worker_frame_on_invalid":         applied("whether a worker with a bad frame stays"),
	"max_connections_per_principal":   applied("how many browsers one caller may have"),
	"allow_stale_owner_role_resume":   applied("whether a browser whose lease went to another may resume"),
	"max_workers":                     applied("how many workers may connect"),
}
