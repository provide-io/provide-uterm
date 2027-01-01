//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package serverconfig is a Go port of the provide-uterm server configuration
// layer (config.py, config_schema.py, config_schema_session.py, profiles.py).
//
// The struct field names, TOML keys, defaults, validation errors, merge, and
// resolution logic mirror the Python Pydantic models exactly so a server.toml
// written for the Python server parses identically here. A server.toml is
// loaded via LoadServerConfig; a decoded mapping (tomllib-style) is validated
// via ConfigFromMapping — both reproduce the Python precedence: user values
// deep-merge over DefaultServerConfig(), then per-model validators run.
package serverconfig

import (
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// CDN URLs for xterm.js and fonts loaded into the operator dashboard HTML.
// These mirror config_schema.py's module constants byte-for-byte.
const (
	XtermCDNDefault    = "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0"
	FitAddonCDNDefault = "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0"
	FontsCDNDefault    = "https://fonts.googleapis.com/css2?family=Fira+Code:wght@400;700&display=swap"

	// TerminalDefaults.SERVER_HOST / SERVER_PORT (provide/uterm/defaults.py).
	ServerHostDefault = "127.0.0.1"
	ServerPortDefault = 8780
)

// ServerBuiltinConnectorTypes mirrors SERVER_BUILTIN_CONNECTOR_TYPES.
var ServerBuiltinConnectorTypes = map[string]struct{}{
	"external": {}, "shell": {}, "ssh": {}, "telnet": {}, "websocket": {}, "ushell": {},
}

// AdminOnlyConnectorTypes are the kinds of session whose commands work with the
// server's own rights: ushell fetches whatever address it is told. Mirrors
// ADMIN_ONLY_CONNECTOR_TYPES.
var AdminOnlyConnectorTypes = map[string]struct{}{"ushell": {}}

// HostConnectorTypes are the kinds of session that reach the machine the server runs on:
// they start a program there, or show the terminal of somebody who logged in. Only an
// admin of the whole server may make one or say what it connects to. All else about them
// is as for any session. Mirrors HOST_CONNECTOR_TYPES.
var HostConnectorTypes = map[string]struct{}{"pty": {}, "pty_capture": {}}

// AuthConfig ports config_schema.AuthConfig. Pointer string fields model the
// Python “str | None“ (a nil pointer is Python None; TOML absence keeps nil).
type AuthConfig struct {
	// DeclaredMode is the mode that was configured where the server has made another of
	// it, as it makes jwt of dev_token. It is no setting.
	DeclaredMode string `json:"-" toml:"-"`

	Mode             string   `json:"mode" toml:"mode"`
	PrincipalHeader  string   `json:"principal_header" toml:"principal_header"`
	RoleHeader       string   `json:"role_header" toml:"role_header"`
	TenantHeader     string   `json:"tenant_header" toml:"tenant_header"`
	PrincipalCookie  string   `json:"principal_cookie" toml:"principal_cookie"`
	RoleCookie       string   `json:"role_cookie" toml:"role_cookie"`
	TenantCookie     string   `json:"tenant_cookie" toml:"tenant_cookie"`
	SurfaceCookie    string   `json:"surface_cookie" toml:"surface_cookie"`
	TokenCookie      string   `json:"token_cookie" toml:"token_cookie"`
	JWTIssuer        string   `json:"jwt_issuer" toml:"jwt_issuer"`
	JWTAudience      string   `json:"jwt_audience" toml:"jwt_audience"`
	JWTJWKSURL       *string  `json:"jwt_jwks_url" toml:"jwt_jwks_url"`
	JWTPublicKeyPEM  *string  `json:"jwt_public_key_pem" toml:"jwt_public_key_pem"`
	JWTAlgorithms    []string `json:"jwt_algorithms" toml:"jwt_algorithms"`
	ClockSkewSeconds int      `json:"clock_skew_seconds" toml:"clock_skew_seconds"`
	JWTRolesClaim    string   `json:"jwt_roles_claim" toml:"jwt_roles_claim"`
	JWTScopesClaim   string   `json:"jwt_scopes_claim" toml:"jwt_scopes_claim"`
	JWTTenantClaim   string   `json:"jwt_tenant_claim" toml:"jwt_tenant_claim"`
	// JwtDefaultRole is applied when a verified JWT carries no known roles
	// claim (typical for Cloudflare Access JWTs). Filtered to viewer/operator/admin.
	JwtDefaultRole string `json:"jwt_default_role" toml:"jwt_default_role"`
	// CfAccessTeamDomain, when set, auto-fills empty JWTJWKSURL and JWTIssuer
	// with the Cloudflare Access team endpoints for that domain.
	// Identity is NEVER taken from Cf-Access-Authenticated-User-Email; only
	// CF-Access-JWT-Assertion / CF_Authorization JWT material is accepted.
	CfAccessTeamDomain     string   `json:"cf_access_team_domain" toml:"cf_access_team_domain"`
	WorkerBearerToken      *string  `json:"worker_bearer_token" toml:"worker_bearer_token"`
	APIKeysEnabled         bool     `json:"api_keys_enabled" toml:"api_keys_enabled"`
	HeaderModeAcknowledged bool     `json:"header_mode_acknowledged" toml:"header_mode_acknowledged"`
	RequireJWTInProduction bool     `json:"require_jwt_in_production" toml:"require_jwt_in_production"`
	TrustedProxyIPs        []string `json:"trusted_proxy_ips" toml:"trusted_proxy_ips"`

	IdentityProvider                string   `json:"identity_provider" toml:"identity_provider"`
	DelegateRoles                   bool     `json:"delegate_roles" toml:"delegate_roles"`
	WebhookIDPURL                   *string  `json:"webhook_idp_url" toml:"webhook_idp_url"`
	WebhookIDPSecret                *string  `json:"webhook_idp_secret" toml:"webhook_idp_secret"`
	WebhookIDPTimeoutS              float64  `json:"webhook_idp_timeout_s" toml:"webhook_idp_timeout_s"`
	WebhookIDPRequireSignedResponse bool     `json:"webhook_idp_require_signed_response" toml:"webhook_idp_require_signed_response"`
	WebhookIDPRequireResponseNonce  bool     `json:"webhook_idp_require_response_nonce" toml:"webhook_idp_require_response_nonce"`
	WebhookIDPForwardHeaders        []string `json:"webhook_idp_forward_headers" toml:"webhook_idp_forward_headers"`
	WebhookIDPForwardCookies        []string `json:"webhook_idp_forward_cookies" toml:"webhook_idp_forward_cookies"`

	AllowAdhocBrowserObservers bool `json:"allow_adhoc_browser_observers" toml:"allow_adhoc_browser_observers"`

	// Gateways are the SSH gateways people may log in through, and SSHKeyMaxIdleDays how
	// long a person may go without signing in before their keys are refused.
	Gateways          []GatewayConfig `json:"gateways" toml:"gateways"`
	SSHKeyMaxIdleDays int             `json:"ssh_key_max_idle_days" toml:"ssh_key_max_idle_days"`
}

func defaultAuthConfig() AuthConfig {
	return AuthConfig{
		Mode:                            "jwt",
		PrincipalHeader:                 "x-uterm-principal",
		RoleHeader:                      "x-uterm-role",
		TenantHeader:                    "x-uterm-tenant",
		PrincipalCookie:                 "uterm_principal",
		RoleCookie:                      "uterm_role",
		TenantCookie:                    "uterm_tenant",
		SurfaceCookie:                   "uterm_surface",
		TokenCookie:                     "uterm_token",
		JWTIssuer:                       "provide-uterm",
		JWTAudience:                     "provide-uterm-server",
		JWTAlgorithms:                   []string{"HS256"},
		ClockSkewSeconds:                15,
		JWTRolesClaim:                   "roles",
		JWTScopesClaim:                  "scope",
		JWTTenantClaim:                  "tenant_id",
		TrustedProxyIPs:                 []string{},
		IdentityProvider:                "local",
		DelegateRoles:                   true,
		WebhookIDPTimeoutS:              2.0,
		WebhookIDPRequireSignedResponse: true,
		WebhookIDPForwardHeaders:        []string{},
		WebhookIDPForwardCookies:        []string{},
		Gateways:                        []GatewayConfig{},
		SSHKeyMaxIdleDays:               30,
	}
}

// AuditConfig ports config_schema.AuditConfig.
type AuditConfig struct {
	ChainEnabled bool    `json:"chain_enabled" toml:"chain_enabled"`
	ChainFile    *string `json:"chain_file" toml:"chain_file"`
}

// UiConfig ports config_schema.UiConfig.
type UiConfig struct {
	AppPath              string `json:"app_path" toml:"app_path"`
	AssetsPath           string `json:"assets_path" toml:"assets_path"`
	XtermCDN             string `json:"xterm_cdn" toml:"xterm_cdn"`
	FitAddonCDN          string `json:"fitaddon_cdn" toml:"fitaddon_cdn"`
	FontsCDN             string `json:"fonts_cdn" toml:"fonts_cdn"`
	XtermCDNIntegrity    string `json:"xterm_cdn_integrity" toml:"xterm_cdn_integrity"`
	FitAddonCDNIntegrity string `json:"fitaddon_cdn_integrity" toml:"fitaddon_cdn_integrity"`
}

// PagesPrefix is what the path of a page begins with: AppPath, but nothing where
// that is the root. A link that began "//" would name another host.
func (u *UiConfig) PagesPrefix() string { return strings.TrimSuffix(u.AppPath, "/") }

func defaultUiConfig() UiConfig {
	return UiConfig{
		AppPath:     "/app",
		AssetsPath:  "/_terminal",
		XtermCDN:    XtermCDNDefault,
		FitAddonCDN: FitAddonCDNDefault,
		FontsCDN:    FontsCDNDefault,
	}
}

// RecordingConfig ports config_schema.RecordingConfig. Directory is a string
// (Python Path); LoadServerConfig resolves it relative to the config file.
type RecordingConfig struct {
	EnabledByDefault   bool    `json:"enabled_by_default" toml:"enabled_by_default"`
	Directory          string  `json:"directory" toml:"directory"`
	MaxBytes           int64   `json:"max_bytes" toml:"max_bytes"`
	RetentionS         int64   `json:"retention_s" toml:"retention_s"`
	ControlChannelMode string  `json:"control_channel_mode" toml:"control_channel_mode"`
	RedactSensitive    bool    `json:"redact_sensitive" toml:"redact_sensitive"`
	StoreType          string  `json:"store_type" toml:"store_type"`
	WebhookURL         *string `json:"webhook_url" toml:"webhook_url"`
	WebhookSecret      *string `json:"webhook_secret" toml:"webhook_secret"`
	WebhookTimeoutS    float64 `json:"webhook_timeout_s" toml:"webhook_timeout_s"`
	FlushIntervalS     float64 `json:"flush_interval_s" toml:"flush_interval_s"`
	FlushBatchSize     int     `json:"flush_batch_size" toml:"flush_batch_size"`
	// ScreenIntervalS is how often, at most, a session's own screen is
	// recorded as it changes. 0 records only the screens sent to a viewer,
	// which for a connector that streams raw output (a PAM capture) means a
	// session nobody watched records its opening screen and nothing after
	// it. Each screen is a whole rendered screen, so this is the recording's
	// size per second of a busy session.
	ScreenIntervalS float64 `json:"screen_interval_s" toml:"screen_interval_s"`
}

func defaultRecordingConfig() RecordingConfig {
	return RecordingConfig{
		Directory:          ".uterm-recordings",
		ControlChannelMode: "exclude",
		RedactSensitive:    true,
		StoreType:          "local",
		WebhookTimeoutS:    2.0,
		FlushIntervalS:     5.0,
		FlushBatchSize:     100,
	}
}

// ControlPlaneConfig ports config_schema.ControlPlaneConfig.
type ControlPlaneConfig struct {
	Backend        string  `json:"backend" toml:"backend"`
	DatabaseURL    *string `json:"database_url" toml:"database_url"`
	ReapIntervalS  int     `json:"reap_interval_s" toml:"reap_interval_s"`
	ReapRetentionS int     `json:"reap_retention_s" toml:"reap_retention_s"`
}

func defaultControlPlaneConfig() ControlPlaneConfig {
	return ControlPlaneConfig{Backend: "memory", ReapIntervalS: 3600, ReapRetentionS: 604800}
}

// SecurityConfig ports config_schema.SecurityConfig.
type SecurityConfig struct {
	Mode                         string  `json:"mode" toml:"mode"`
	DevModeAcknowledged          bool    `json:"dev_mode_acknowledged" toml:"dev_mode_acknowledged"`
	CSP                          *string `json:"csp" toml:"csp"`
	HSTS                         *string `json:"hsts" toml:"hsts"`
	XFrameOptions                *string `json:"x_frame_options" toml:"x_frame_options"`
	XContentTypeOptions          *string `json:"x_content_type_options" toml:"x_content_type_options"`
	ReferrerPolicy               *string `json:"referrer_policy" toml:"referrer_policy"`
	PermissionsPolicy            *string `json:"permissions_policy" toml:"permissions_policy"`
	BlockPrivateConnectorTargets bool    `json:"block_private_connector_targets" toml:"block_private_connector_targets"`
	// UshellBlockPrivateAddresses keeps fetch, render and cast of a ushell to the
	// internet, as a webhook is, a redirect of theirs too. Off, they reach whatever
	// the server does: only admins use ushell. In a cloud the metadata address
	// hands out the server's own credentials. conformance/EGRESS_GUARD.md §8.
	UshellBlockPrivateAddresses bool   `json:"ushell_block_private_addresses" toml:"ushell_block_private_addresses"`
	DefaultSessionVisibility    string `json:"default_session_visibility" toml:"default_session_visibility"`
	// EgressProxyURL is a proxy every webhook request leaves through, session
	// webhooks and the operator's alike. Unset, those requests connect directly,
	// and only to the addresses that were checked. The proxies the environment
	// names are never used. Connectors do not use this one.
	//
	// With it, an address in a webhook's URL is still checked here, and a
	// loopback target, where permitted, is still dialled directly. Other names
	// go to the proxy, which becomes responsible for refusing internal
	// addresses. conformance/EGRESS_GUARD.md §7.
	EgressProxyURL *egress.ProxyURL `json:"egress_proxy_url" toml:"egress_proxy_url"`
}

func defaultSecurityConfig() SecurityConfig {
	return SecurityConfig{Mode: "strict", DefaultSessionVisibility: "public"}
}

// TunnelConfig ports config_schema.TunnelConfig.
type TunnelConfig struct {
	TokenTTLS      int    `json:"token_ttl_s" toml:"token_ttl_s"`
	TokenTransport string `json:"token_transport" toml:"token_transport"`
	CookieSecure   bool   `json:"cookie_secure" toml:"cookie_secure"`
	CookieSamesite string `json:"cookie_samesite" toml:"cookie_samesite"`
	IPBinding      bool   `json:"ip_binding" toml:"ip_binding"`
}

func defaultTunnelConfig() TunnelConfig {
	return TunnelConfig{TokenTTLS: 3600, TokenTransport: "cookie", CookieSecure: true, CookieSamesite: "lax"}
}

// WebhooksConfig ports config_schema.WebhooksConfig.
type WebhooksConfig struct {
	AllowLoopbackDestinations bool `json:"allow_loopback_destinations" toml:"allow_loopback_destinations"`
}

// SessionPersistenceConfig ports config_schema.SessionPersistenceConfig:
// PAM capture sessions kept across a restart, and after they end
// ([session_persistence]). A table of its own rather than [sessions], which
// is the list of static session definitions.
type SessionPersistenceConfig struct {
	// PersistCapture keeps each PAM capture session's definition and screen
	// in a file, and re-creates it at startup while its login is alive.
	PersistCapture bool `json:"persist_capture" toml:"persist_capture"`
	// PreviousKeepDays keeps an ended capture session's last screen,
	// read-only, for this many days (0 keeps none).
	PreviousKeepDays int `json:"previous_keep_days" toml:"previous_keep_days"`
	// PreviousScrollbackLines is the most rows of scrollback a previous
	// session keeps.
	PreviousScrollbackLines int `json:"previous_scrollback_lines" toml:"previous_scrollback_lines"`
	// StateDir is where the files go: an absolute path to a directory this
	// server's user owns, mode 0700 (created so if it is missing). Named
	// outright rather than derived from another setting, so two servers never
	// share one by accident. Required when either feature above is on.
	StateDir *string `json:"state_dir" toml:"state_dir"`
}

// MaxPreviousKeepDays and MaxPreviousScrollbackLines bound
// [session_persistence], as the reference does.
const (
	MaxPreviousKeepDays        = defaults.MaxPreviousKeepDays
	MaxPreviousScrollbackLines = defaults.MaxPreviousScrollbackLines
)

// ProfileStoreConfig ports config_schema.ProfileStoreConfig.
type ProfileStoreConfig struct {
	Directory string `json:"directory" toml:"directory"`
}

func defaultProfileStoreConfig() ProfileStoreConfig {
	return ProfileStoreConfig{Directory: ".uterm-profiles"}
}

// ServerBindConfig ports config_schema.ServerBindConfig.
type ServerBindConfig struct {
	Host           string   `json:"host" toml:"host"`
	Port           int      `json:"port" toml:"port"`
	PublicBaseURL  string   `json:"public_base_url" toml:"public_base_url"`
	Title          string   `json:"title" toml:"title"`
	NodeID         string   `json:"node_id" toml:"node_id"`
	AllowedOrigins []string `json:"allowed_origins" toml:"allowed_origins"`
	MaxSessions    *int     `json:"max_sessions" toml:"max_sessions"`
	// assumedBaseURL is the PublicBaseURL that nobody has written.
	assumedBaseURL string
}

// AssumePublicBaseURL takes url for the server's address, though nobody has said that it
// is.
func (s *ServerBindConfig) AssumePublicBaseURL(url string) {
	s.PublicBaseURL, s.assumedBaseURL = url, url
}

// NamesPublicAddress reports whether PublicBaseURL was written out.
func (s *ServerBindConfig) NamesPublicAddress() bool { return s.PublicBaseURL != s.assumedBaseURL }

// ListensAt is the URL of where the server listens.
func (s *ServerBindConfig) ListensAt(scheme string) string {
	host := s.Host
	if strings.Contains(host, ":") {
		host = "[" + host + "]"
	}
	return scheme + "://" + host + ":" + strconv.Itoa(s.Port)
}

func defaultServerBindConfig() ServerBindConfig {
	return ServerBindConfig{
		Host: ServerHostDefault, Port: ServerPortDefault, Title: "provide-uterm-server",
		NodeID: "default", AllowedOrigins: []string{},
	}
}

// PamConfig ports config_schema.PamConfig.
type PamConfig struct {
	NotifySocket       *string `json:"notify_socket" toml:"notify_socket"`
	Mode               string  `json:"mode" toml:"mode"`
	AutoSession        bool    `json:"auto_session" toml:"auto_session"`
	AutoSessionCommand string  `json:"auto_session_command" toml:"auto_session_command"`
	RelayURL           *string `json:"relay_url" toml:"relay_url"`
	RelayToken         *string `json:"relay_token" toml:"relay_token"`
	CaptureSocketDir   *string `json:"capture_socket_dir" toml:"capture_socket_dir"`
	RequirePeerUIDs    *[]int  `json:"require_peer_uids" toml:"require_peer_uids"`
	// CaptureSocketMode is the permissions of every capture socket this
	// server binds for a pty_capture session: those PAM asks for, those the
	// sessions API names, and those re-bound for a session kept across a
	// restart. 0o600 lets only this server's user connect; 0o660 lets the
	// socket directory's group in too, for producers (the shim, a session
	// supervisor) that run as another user. The group comes from the
	// directory (setgid), so nothing is chowned. Not the notify socket:
	// pam_uterm writes that one as root.
	CaptureSocketMode int `json:"capture_socket_mode" toml:"capture_socket_mode"`
	// CaptureOwner is how a capture session's owner is set at creation:
	// "pam_user" (default), "hook" (ask a configured URL), or "none".
	CaptureOwner string `json:"capture_owner" toml:"capture_owner"`
	// TenantID is the tenant that the sessions of this machine's logins belong to.
	// Without it they belong to none: their owner without a tenant and the admins of
	// the whole server reach them.
	TenantID                 *string `json:"tenant_id" toml:"tenant_id"`
	CaptureOwnerHookURL      *string `json:"capture_owner_hook_url" toml:"capture_owner_hook_url"`
	CaptureOwnerHookSecret   *string `json:"capture_owner_hook_secret" toml:"capture_owner_hook_secret"`
	CaptureOwnerHookTimeoutS float64 `json:"capture_owner_hook_timeout_s" toml:"capture_owner_hook_timeout_s"`
}

func defaultPamConfig() PamConfig {
	return PamConfig{
		Mode:                     defaults.PamMode,
		AutoSessionCommand:       defaults.PamAutoSessionCommand,
		CaptureSocketMode:        OwnerOnlyCaptureSocketMode,
		CaptureOwner:             defaults.PamCaptureOwner,
		CaptureOwnerHookTimeoutS: defaults.PamCaptureOwnerHookTimeoutS,
	}
}

// GovernanceConfig ports config_schema.GovernanceConfig.
type GovernanceConfig struct {
	OutputPolicy                string   `json:"output_policy" toml:"output_policy"`
	OutputPolicyWebhookURL      *string  `json:"output_policy_webhook_url" toml:"output_policy_webhook_url"`
	OutputPolicyWebhookSecret   *string  `json:"output_policy_webhook_secret" toml:"output_policy_webhook_secret"`
	OutputPolicyWebhookTimeoutS float64  `json:"output_policy_webhook_timeout_s" toml:"output_policy_webhook_timeout_s"`
	PolicyWebhookURL            *string  `json:"policy_webhook_url" toml:"policy_webhook_url"`
	PolicyWebhookSecret         *string  `json:"policy_webhook_secret" toml:"policy_webhook_secret"`
	PolicyWebhookTimeoutS       float64  `json:"policy_webhook_timeout_s" toml:"policy_webhook_timeout_s"`
	DiscoveryProvider           string   `json:"discovery_provider" toml:"discovery_provider"`
	RegistryWebhookURL          *string  `json:"registry_webhook_url" toml:"registry_webhook_url"`
	RegistryWebhookSecret       *string  `json:"registry_webhook_secret" toml:"registry_webhook_secret"`
	RegistryWebhookIntervalS    float64  `json:"registry_webhook_interval_s" toml:"registry_webhook_interval_s"`
	AuthzWebhookURL             *string  `json:"authz_webhook_url" toml:"authz_webhook_url"`
	AuthzWebhookSecret          *string  `json:"authz_webhook_secret" toml:"authz_webhook_secret"`
	AuthzWebhookTimeoutS        float64  `json:"authz_webhook_timeout_s" toml:"authz_webhook_timeout_s"`
	BehavioralAuditURL          *string  `json:"behavioral_audit_url" toml:"behavioral_audit_url"`
	BehavioralAuditSecret       *string  `json:"behavioral_audit_secret" toml:"behavioral_audit_secret"`
	BehavioralAuditIntervalS    float64  `json:"behavioral_audit_interval_s" toml:"behavioral_audit_interval_s"`
	BehavioralMaxCPS            *float64 `json:"behavioral_max_cps" toml:"behavioral_max_cps"`
	BehavioralMinJitter         *float64 `json:"behavioral_min_jitter" toml:"behavioral_min_jitter"`
	BehavioralFailOpen          bool     `json:"behavioral_fail_open" toml:"behavioral_fail_open"`
	TelemetryWebhookURL         *string  `json:"telemetry_webhook_url" toml:"telemetry_webhook_url"`
	TelemetryWebhookSecret      *string  `json:"telemetry_webhook_secret" toml:"telemetry_webhook_secret"`
	TelemetryWebhookTimeoutS    float64  `json:"telemetry_webhook_timeout_s" toml:"telemetry_webhook_timeout_s"`
	ExternalConnectors          []string `json:"external_connectors" toml:"external_connectors"`
}

func defaultGovernanceConfig() GovernanceConfig {
	return GovernanceConfig{
		OutputPolicy:                "off",
		OutputPolicyWebhookTimeoutS: 2.0,
		PolicyWebhookTimeoutS:       2.0,
		DiscoveryProvider:           "webhook",
		RegistryWebhookIntervalS:    60.0,
		AuthzWebhookTimeoutS:        2.0,
		BehavioralAuditIntervalS:    30.0,
		TelemetryWebhookTimeoutS:    2.0,
		ExternalConnectors:          []string{},
	}
}

// GraphicalTargetConfig ports the C# ServerConfig.GraphicalTargetDefinition —
// the config-file shape of a seeded graphical target (mirrors the
// [[graphical_targets]] table). Note: min_role was intentionally dropped.
type GraphicalTargetConfig struct {
	TargetID      string  `json:"target_id" toml:"target_id"`
	TenantID      string  `json:"tenant_id" toml:"tenant_id"`
	Protocol      string  `json:"protocol" toml:"protocol"`
	TargetAddress string  `json:"target_address" toml:"target_address"`
	VMName        *string `json:"vm_name" toml:"vm_name"`
	Name          string  `json:"name" toml:"name"`
	Description   *string `json:"description" toml:"description"`
	Enabled       bool    `json:"enabled" toml:"enabled"`
	Width         int     `json:"width" toml:"width"`
	Height        int     `json:"height" toml:"height"`
	IsStatic      bool    `json:"is_static" toml:"is_static"`

	// Config carries protocol-specific parameters (TOML [graphical_targets.config]),
	// e.g. the litevirt vm_name. Seeded verbatim into the target's Config map.
	Config map[string]any `json:"config" toml:"config"`
}

// UtermServerConfig ports config_schema.UtermServerConfig, the top-level model.
type UtermServerConfig struct {
	Environment  string             `json:"environment" toml:"environment"`
	Server       ServerBindConfig   `json:"server" toml:"server"`
	Auth         AuthConfig         `json:"auth" toml:"auth"`
	ControlPlane ControlPlaneConfig `json:"control_plane" toml:"control_plane"`
	UI           UiConfig           `json:"ui" toml:"ui"`
	Recording    RecordingConfig    `json:"recording" toml:"recording"`
	Profiles     ProfileStoreConfig `json:"profiles" toml:"profiles"`
	Security     SecurityConfig     `json:"security" toml:"security"`
	Tunnel       TunnelConfig       `json:"tunnel" toml:"tunnel"`
	Webhooks     WebhooksConfig     `json:"webhooks" toml:"webhooks"`
	// SessionPersistence is [session_persistence].
	SessionPersistence SessionPersistenceConfig `json:"session_persistence" toml:"session_persistence"`
	Pam                PamConfig                `json:"pam" toml:"pam"`
	Governance         GovernanceConfig         `json:"governance" toml:"governance"`
	Audit              AuditConfig              `json:"audit" toml:"audit"`
	// FanoutAllowUnknownMembers permits dormant group members at creation.
	// Send-time session authorization remains mandatory.
	FanoutAllowUnknownMembers bool                `json:"fanout_allow_unknown_members" toml:"fanout_allow_unknown_members"`
	Sessions                  []SessionDefinition `json:"sessions" toml:"sessions"`

	// GraphicalTargets are seeded as immutable system targets at boot.
	GraphicalTargets []GraphicalTargetConfig `json:"graphical_targets" toml:"graphical_targets"`

	SessionIdleTimeoutS    int     `json:"session_idle_timeout_s" toml:"session_idle_timeout_s"`
	SessionRetentionS      int     `json:"session_retention_s" toml:"session_retention_s"`
	BrowserRateLimitPerSec float64 `json:"browser_rate_limit_per_sec" toml:"browser_rate_limit_per_sec"`
	// RestAcquireRateLimitPerSec / RestSendRateLimitPerSec are the ceilings for
	// the REST hijack API's token buckets (tokens/sec, burst = one second of
	// the same rate). Each is applied twice: once globally and once per calling
	// client, so a single client can never consume more than its own share.
	// acquire guards POST /hijack/acquire — the expensive, state-changing lease
	// grab; send is shared by the hijack send *and* step endpoints, which are
	// cheap keystroke-rate calls. Defaults are the hub's built-in values, so an
	// unset deployment is unchanged.
	RestAcquireRateLimitPerSec float64 `json:"rest_acquire_rate_limit_per_sec" toml:"rest_acquire_rate_limit_per_sec"`
	RestSendRateLimitPerSec    float64 `json:"rest_send_rate_limit_per_sec" toml:"rest_send_rate_limit_per_sec"`
	JoinScreenTimeout          string  `json:"join_screen_timeout" toml:"join_screen_timeout"`
	WorkerFrameOnInvalid       string  `json:"worker_frame_on_invalid" toml:"worker_frame_on_invalid"`
	MaxConnectionsPerPrincipal int     `json:"max_connections_per_principal" toml:"max_connections_per_principal"`
	// AllowStaleOwnerRoleResume lets a browser that held the hijack when it
	// went come back without it, in its role only, when somebody else has it by
	// then. Otherwise its resume is refused.
	AllowStaleOwnerRoleResume bool `json:"allow_stale_owner_role_resume" toml:"allow_stale_owner_role_resume"`
	MaxWorkers                int  `json:"max_workers" toml:"max_workers"`
}

// DefaultServerConfig returns a runnable default config, mirroring
// config.default_server_config() / UtermServerConfig() field defaults.
func DefaultServerConfig() *UtermServerConfig {
	return &UtermServerConfig{
		Environment:  "production",
		Server:       defaultServerBindConfigDerived(),
		Auth:         defaultAuthConfigForApp(),
		ControlPlane: defaultControlPlaneConfig(),
		UI:           defaultUiConfig(),
		Recording:    defaultRecordingConfig(),
		Profiles:     defaultProfileStoreConfig(),
		Security:     defaultSecurityConfig(),
		Tunnel:       defaultTunnelConfig(),
		Webhooks:     WebhooksConfig{},
		SessionPersistence: SessionPersistenceConfig{
			PreviousKeepDays:        defaults.PreviousKeepDays,
			PreviousScrollbackLines: defaults.PreviousScrollbackLines,
		},
		Pam:                        defaultPamConfig(),
		Governance:                 defaultGovernanceConfig(),
		Audit:                      AuditConfig{},
		Sessions:                   defaultSessions(),
		BrowserRateLimitPerSec:     300,
		RestAcquireRateLimitPerSec: 5,
		RestSendRateLimitPerSec:    20,
		JoinScreenTimeout:          "keep",
		WorkerFrameOnInvalid:       "drop",
		MaxConnectionsPerPrincipal: 25,
		MaxWorkers:                 10000,
	}
}

// defaultAuthConfigForApp mirrors UtermServerConfig.auth's default_factory,
// which constructs AuthConfig(mode="dev_token") rather than the class default.
func defaultAuthConfigForApp() AuthConfig {
	a := defaultAuthConfig()
	a.Mode = "dev_token"
	return a
}

// defaultServerBindConfigDerived applies the _derive_public_base_url validator.
func defaultServerBindConfigDerived() ServerBindConfig {
	s := defaultServerBindConfig()
	deriveServerURL(&s)
	return s
}

func defaultSessions() []SessionDefinition {
	return []SessionDefinition{newDefaultShellSession()}
}
