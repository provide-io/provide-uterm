//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"errors"
	"fmt"
	"math"
	"net/url"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
)

// loopbackHosts mirrors _LOOPBACK_HOSTS in config_schema.py.
var loopbackHosts = map[string]struct{}{"localhost": {}, "127.0.0.1": {}, "::1": {}}

// IsLoopbackHost reports whether host names the loopback interface. Port of
// app/auth.py's _is_loopback_host, over the same three-name set.
//
// Deriving permissiveness from the bind address is an established idiom in this
// codebase — the reference gates require_jwt_in_production, auth.mode="header"
// and security.mode="dev" on exactly this helper — because a loopback-bound
// listener has no remote callers to defend against. The webhook egress guard
// uses it for the same reason (conformance/EGRESS_GUARD.md §3).
//
// It is a literal set membership rather than net.IP.IsLoopback deliberately:
// the reference is normative here, and the difference (127.0.0.2 counts as
// loopback for IsLoopback, not for this set) errs toward *refusing* loopback
// webhook destinations, which is the safe direction to differ in.
func IsLoopbackHost(host string) bool {
	_, ok := loopbackHosts[strings.ToLower(strings.TrimSpace(host))]
	return ok
}

// requireSecureURL ports _require_secure_url: reject a cleartext http:// URL
// unless its host is loopback; https:// is always allowed; any other scheme
// raises. Mirrors the SSRF guard byte-for-byte including error messages.
func requireSecureURL(u *string, field string) error {
	if u == nil || *u == "" {
		return nil
	}
	parsed, err := url.Parse(*u)
	if err != nil {
		return fmt.Errorf("%s must use http(s)", field)
	}
	scheme := strings.ToLower(parsed.Scheme)
	if scheme == "https" {
		return nil
	}
	if scheme != "http" {
		return fmt.Errorf("%s must use http(s)", field)
	}
	host := strings.ToLower(parsed.Hostname())
	if _, ok := loopbackHosts[host]; ok {
		return nil
	}
	if strings.HasSuffix(host, ".localhost") {
		return nil
	}
	return fmt.Errorf("%s must use https:// (cleartext http:// is only allowed for loopback hosts)", field)
}

// cleanPath ports config_schema._clean_path.
//
// The leading run collapses to one slash rather than being kept: the path is a
// link prefix (app_path + "/operator/..."), and one that begins "//" is a
// protocol-relative URL pointing off-site. Browsers read a backslash as "/" and drop
// tab/CR/LF, so those join the run.
func cleanPath(value, fallback string) string {
	text := value
	if text == "" {
		text = fallback
	}
	text = "/" + strings.TrimLeft(strings.TrimSpace(text), "/\\\t\r\n")
	text = strings.TrimRight(text, "/")
	if text == "" {
		return "/"
	}
	return text
}

// deriveServerURL ports ServerBindConfig._derive_public_base_url.
func deriveServerURL(s *ServerBindConfig) {
	if s.PublicBaseURL == "" {
		s.PublicBaseURL = fmt.Sprintf("http://%s:%d", s.Host, s.Port)
	}
}

func normalizeUI(ui *UiConfig) {
	ui.AppPath = cleanPath(ui.AppPath, "/app")
	ui.AssetsPath = cleanPath(ui.AssetsPath, "/_terminal")
}

func literalError(field string, options ...string) error {
	return settingError(field, InputError(oneOf(options)))
}

// oneOf is the reference's refusal of a value that is none of options.
func oneOf(options []string) string {
	last := len(options) - 1
	return fmt.Sprintf("Input should be '%s' or '%s'", strings.Join(options[:last], "', '"), options[last])
}

func inSet(v string, options ...string) bool {
	for _, o := range options {
		if v == o {
			return true
		}
	}
	return false
}

// applyCfAccessTeamDomain fills empty JWTJWKSURL / JWTIssuer from a Cloudflare
// Access team domain. Explicit operator values always win.
func applyCfAccessTeamDomain(a *AuthConfig) {
	team := strings.TrimSpace(a.CfAccessTeamDomain)
	if team == "" {
		return
	}
	// Strip accidental scheme/path so "https://myteam.cloudflareaccess.com" also works.
	team = strings.TrimPrefix(team, "https://")
	team = strings.TrimPrefix(team, "http://")
	if i := strings.Index(team, "/"); i >= 0 {
		team = team[:i]
	}
	team = strings.TrimSuffix(team, ".cloudflareaccess.com")
	team = strings.TrimSpace(team)
	if team == "" {
		return
	}
	if strings.TrimSpace(ptrOr(a.JWTJWKSURL)) == "" {
		u := fmt.Sprintf("https://%s.cloudflareaccess.com/cdn-cgi/access/certs", team)
		a.JWTJWKSURL = &u
	}
	if strings.TrimSpace(a.JWTIssuer) == "" {
		a.JWTIssuer = fmt.Sprintf("https://%s.cloudflareaccess.com", team)
	}
}

// validateAuth ports the AuthConfig model_validators.
func validateAuth(a *AuthConfig) error {
	applyCfAccessTeamDomain(a)
	if !inSet(a.IdentityProvider, "local", "webhook") {
		return literalError("auth.identity_provider", "local", "webhook")
	}
	if a.RequireUpstreamProxySecret && strings.TrimSpace(ptrOr(a.UpstreamProxySecret)) == "" {
		return fmt.Errorf(
			"auth.upstream_proxy_secret is required when auth.require_upstream_proxy_secret=True") // pragma: allowlist secret
	}
	if err := requireSecureURL(a.WebhookIDPURL, "auth.webhook_idp_url"); err != nil {
		return err
	}
	if err := requireSecureURL(a.JWTJWKSURL, "auth.jwt_jwks_url"); err != nil {
		return err
	}
	if a.IdentityProvider == "webhook" && a.WebhookIDPRequireSignedResponse &&
		strings.TrimSpace(ptrOr(a.WebhookIDPSecret)) == "" {
		return fmt.Errorf(
			"requiring a signed IdP response needs auth.webhook_idp_secret; set the secret or " +
				"set auth.webhook_idp_require_signed_response=false to disable verification")
	}
	return nil
}

// validateRateLimit ports config_schema._validate_rate_limit: refuse any rate
// the limiter cannot honour verbatim.
//
// It guards all three configured ceilings — the two REST hijack budgets and the
// browser input budget. One validator, because they share one
// [hub.TokenBucket]: same burst-equals-rate rule, therefore the same floor.
//
// A rate limit is trusted, so it must never end up looser than what the
// operator wrote, and it must never be a limit the limiter cannot express.
//
// 0 is refused rather than interpreted: read as "unlimited" it would silently
// disable the limit, read as "refuse everything" it would silently brick the
// surface it guards, and there is no way to tell which the operator meant.
// Negative values are refused for the same reason.
//
// Anything below [hub.MinRatePerSec] is refused for both halves of that. The
// limiter clamps to the floor, so accepting a lower rate would quietly hand
// back a *higher* rate than was configured; and the sub-1/sec band is not a
// tight policy at all — a bucket whose burst is one second of its rate never
// holds the whole token a call costs, so it denies everything forever. "One
// call every ten seconds" is not a stricter limit than one per second, it is
// an outage, which is the same silent bricking 0 is refused to prevent.
//
// The browser key is the one that most needed this. The REST rates reach their
// bucket through [hub.NewRateLimiter], which clamps them to the floor, so a
// sub-floor value there was merely a silent loosening. The browser rate is
// never clamped: the per-connection bucket is built straight from the hub
// attribute (server.newBrowserBuckets → [hub.NewTokenBucket]), so a sub-floor
// value arrived as written and denied every browser message for the life of the
// process — an operator bricking their own deployment with a value that reads
// like "no limit". Go accidentally softened only the exact-0 case, whose
// zero-means-unset default in TermHubConfig substitutes 30; 0.5, 0.99,
// negatives, NaN and +Inf all reached the bucket unclamped.
//
// Non-finite values are refused explicitly, because neither is caught by the
// range test alone. +Inf compares true against every floor, and an unbounded
// limit is the same silent disabling as 0. NaN compares false against
// everything, which the `!(v >= min)` form below already refuses — that form
// is deliberate: `v < min` would admit NaN.
func validateRateLimit(field string, value float64) error {
	if math.IsInf(value, 0) || math.IsNaN(value) {
		return rateLimitError(field, value)
	}
	if !(value >= hub.MinRatePerSec) { //nolint:staticcheck // QF1001: `!(x >= y)` is deliberate — it refuses NaN, `x < y` admits it
		return rateLimitError(field, value)
	}
	return nil
}

// rateLimitError is the refusal message: it names the offending key, states
// the floor, and echoes the value that was written. A value that is not a
// number at all (NaN, ±inf) is told so, as the reference's validator says it.
func rateLimitError(field string, value float64) error {
	floor := pyFloat(hub.MinRatePerSec)
	if math.IsInf(value, 0) || math.IsNaN(value) {
		return fmt.Errorf("%s must be a finite number >= %s, got: %s", field, floor, pyFloat(value))
	}
	return fmt.Errorf("%s must be >= %s, got: %s", field, floor, pyFloat(value))
}

// pyFloat renders a float the way Python's repr does, so a refusal reads
// identically across the two ports: 0 → "0.0", NaN → "nan".
func pyFloat(v float64) string {
	// Deliberately an if-chain rather than a tagless `switch { case ...: }`: Go's
	// coverage instrumentation attributes a case body's counter starting *after*
	// the case guard, so the guard expression itself sits in a gap no block
	// covers — go-gremlins then reports any mutable literal inside a guard (the
	// -1 sign below) as permanently NOT_COVERED regardless of test quality. An
	// if-condition does not have this gap (its guard is part of the preceding
	// block, which runs on every call), so TestPyFloat's -Inf case actually
	// mutation-tests the sign literal.
	if math.IsNaN(v) {
		return "nan"
	}
	if math.IsInf(v, 1) {
		return "inf"
	}
	if math.IsInf(v, -1) {
		return "-inf"
	}
	return pyFiniteRepr(v)
}

// pyFiniteRepr is CPython's float_repr for a finite v: the shortest digits
// that round-trip (strconv's 'e' with precision -1 gives the same ones),
// laid out the way repr lays them out. FormatFloat's own 'g' cannot be
// used: it switches to exponent notation from 1e6 ("1e+06"), where repr
// stays fixed ("1000000.0") until 1e16.
//
// The layout, for decimal exponent x (the digits read d.ddd × 10^x):
//   - x < -4 or x >= 16: exponent notation, "1e-05", "1.5e+16", "-1e+20":
//     the digits with a point after the first only when there are more, then
//     a lower-case e, a sign and at least two exponent digits.
//   - otherwise fixed notation, always with a point and at least one digit
//     after it: "0.0001", "1234567.0", "1234567890123456.0", "-0.0".
func pyFiniteRepr(v float64) string {
	e := strconv.FormatFloat(v, 'e', -1, 64) // "-1.2345e+06"
	sign := ""
	if e[0] == '-' {
		sign, e = "-", e[1:]
	}
	mant, expText, _ := strings.Cut(e, "e")
	x, _ := strconv.Atoi(expText)
	digits := strings.Replace(mant, ".", "", 1)
	if x < -4 || x >= 16 {
		out := digits[:1]
		if len(digits) > 1 {
			out += "." + digits[1:]
		}
		expSign := "+"
		if x < 0 {
			expSign, x = "-", -x
		}
		return fmt.Sprintf("%s%se%s%02d", sign, out, expSign, x)
	}
	point := x + 1 // digits before the decimal point
	// An if-chain rather than a tagless switch, for the coverage reason
	// pyFloat gives.
	if point <= 0 {
		return sign + "0." + strings.Repeat("0", -point) + digits
	}
	if point >= len(digits) {
		return sign + digits + strings.Repeat("0", point-len(digits)) + ".0"
	}
	return sign + digits[:point] + "." + digits[point:]
}

func validateAudit(a *AuditConfig) error {
	if a.ChainEnabled && strings.TrimSpace(ptrOr(a.ChainFile)) == "" {
		return fmt.Errorf("audit.chain_enabled requires audit.chain_file (the append-only WORM log path)")
	}
	return nil
}

// validateSessionPersistence is SessionPersistenceConfig's two bounds, in the
// reference's words.
func validateSessionPersistence(p *SessionPersistenceConfig) error {
	if p.PreviousKeepDays < 0 || p.PreviousKeepDays > MaxPreviousKeepDays {
		return fmt.Errorf(
			"session_persistence.previous_keep_days must be between 0 (keep no previous sessions) and %d, got: %d",
			MaxPreviousKeepDays, p.PreviousKeepDays)
	}
	if p.PreviousScrollbackLines < 0 || p.PreviousScrollbackLines > MaxPreviousScrollbackLines {
		return fmt.Errorf("session_persistence.previous_scrollback_lines must be between 0 and %d, got: %d",
			MaxPreviousScrollbackLines, p.PreviousScrollbackLines)
	}
	if p.StateDir != nil {
		dir := pyPath(*p.StateDir)
		if !strings.HasPrefix(dir, "/") {
			return fmt.Errorf("session_persistence.state_dir must be an absolute path, got: %s", dir)
		}
		p.StateDir = &dir
	}
	if p.StateDir == nil && (p.PersistCapture || p.PreviousKeepDays > 0) {
		return errors.New(StateDirRequired)
	}
	return nil
}

// StateDirRequired is the reference's refusal of a config that turns either
// [session_persistence] feature on without naming its state_dir. One literal:
// a constant joined with + is a mutant no test can reach, constants having no
// coverage block.
const StateDirRequired = "session_persistence.state_dir is required when session_persistence.persist_capture is on or session_persistence.previous_keep_days is above 0"

// pyPath is a path as Python's pathlib.Path writes it: duplicate and trailing
// separators and bare "." components gone, ".." kept, and an empty relative
// path written ".". The reference normalises state_dir so, and its refusals
// quote it so.
func pyPath(path string) string {
	var parts []string
	for _, part := range strings.Split(path, "/") {
		if part != "" && part != "." {
			parts = append(parts, part)
		}
	}
	joined := strings.Join(parts, "/")
	if strings.HasPrefix(path, "/") {
		return "/" + joined
	}
	if joined == "" {
		return "."
	}
	return joined
}

// validateScreenInterval is RecordingConfig._validate_screen_interval_s:
// recording.screen_interval_s is 0 (off) or a finite number of seconds no
// shorter than the settle period. NaN passed a plain `< 0` test and then
// failed every comparison the recorder makes; +Inf records one screen and
// never another (and overflows a Duration); and an interval under the settle
// period records whole screens fast enough to fill a quota in minutes. The
// range test is written `!(v >= floor)` so NaN is refused by it too.
func validateScreenInterval(v float64) error {
	floor := defaults.RecordedScreenSettleS
	if v != 0 && (math.IsInf(v, 0) || math.IsNaN(v) || !(v >= floor)) { //nolint:staticcheck // QF1001: deliberate, refuses NaN
		return screenIntervalError(v)
	}
	return nil
}

// screenIntervalError is the reference's refusal, the value printed as
// Python prints a float (-1 as -1.0, nan as nan).
func screenIntervalError(v float64) error {
	return fmt.Errorf(
		"recording.screen_interval_s must be 0 (only screens sent to a viewer) or a finite number of seconds >= %s, got: %s",
		pyFloat(defaults.RecordedScreenSettleS), pyFloat(v))
}

func validateRecording(r *RecordingConfig) error {
	if r.MaxBytes < 0 {
		return fmt.Errorf("recording.max_bytes must be >= 0 (0 = unlimited), got: %d", r.MaxBytes)
	}
	if r.RetentionS < 0 {
		return fmt.Errorf("recording.retention_s must be >= 0 (0 = keep indefinitely), got: %d", r.RetentionS)
	}
	if err := validateScreenInterval(r.ScreenIntervalS); err != nil {
		return err
	}
	if !inSet(r.ControlChannelMode, "exclude", "wire") {
		return literalError("recording.control_channel_mode", "exclude", "wire")
	}
	if !inSet(r.StoreType, "local", "memory", "null", "webhook") {
		return literalError("recording.store_type", "local", "memory", "null", "webhook")
	}
	return requireSecureURL(r.WebhookURL, "recording.webhook_url")
}

func validateControlPlane(c *ControlPlaneConfig) error {
	if !inSet(c.Backend, "memory", "sqlite") {
		return literalError("control_plane.backend", "memory", "sqlite")
	}
	if c.ReapIntervalS <= 0 {
		return fmt.Errorf("control_plane.reap_interval_s must be > 0, got: %d", c.ReapIntervalS)
	}
	if c.ReapRetentionS < 0 {
		return fmt.Errorf(
			"control_plane.reap_retention_s must be >= 0 (0 = reap as soon as past expiry), got: %d", c.ReapRetentionS)
	}
	if c.Backend == "sqlite" && strings.TrimSpace(ptrOr(c.DatabaseURL)) == "" {
		return fmt.Errorf("control_plane.database_url is required when control_plane.backend='sqlite'")
	}
	return nil
}

func validateSecurity(s *SecurityConfig) error {
	if !inSet(s.Mode, "strict", "dev") {
		return literalError("security.mode", "strict", "dev")
	}
	if !inSet(s.DefaultSessionVisibility, "public", "operator", "private") {
		return literalError("security.default_session_visibility", "public", "operator", "private")
	}
	if s.EgressProxyURL != nil {
		if _, err := egress.ParseProxyURL(*s.EgressProxyURL); err != nil {
			return err
		}
	}
	return nil
}

func validateTunnel(t *TunnelConfig) error {
	if !inSet(t.TokenTransport, "query", "cookie", "both") {
		return literalError("tunnel.token_transport", "query", "cookie", "both")
	}
	if !inSet(t.CookieSamesite, "lax", "strict", "none") {
		return literalError("tunnel.cookie_samesite", "lax", "strict", "none")
	}
	if t.TokenTTLS < 60 {
		return fmt.Errorf("tunnel.token_ttl_s must be >= 60, got: %d", t.TokenTTLS)
	}
	return nil
}

func validatePam(p *PamConfig) error {
	if !inSet(p.Mode, "notify", "capture") {
		return literalError("pam.mode", "notify", "capture")
	}
	if err := validateCaptureSocketMode(p.CaptureSocketMode); err != nil {
		return err
	}
	if !inSet(p.CaptureOwner, "pam_user", "hook", "none") {
		return literalError("pam.capture_owner", "pam_user", "hook", "none")
	}
	var err error
	if p.TenantID, err = identity.ConfiguredTenant(identity.Text(p.TenantID)); err != nil {
		return err
	}
	if s := p.CaptureOwnerHookTimeoutS; s < 0.1 || s > 5.0 {
		return fmt.Errorf("pam.capture_owner_hook_timeout_s must be between 0.1 and 5.0, got: %s", pyFloat(s))
	}
	if p.CaptureOwner == "hook" {
		if p.CaptureOwnerHookURL == nil || *p.CaptureOwnerHookURL == "" {
			return fmt.Errorf("pam.capture_owner_hook_url is required when pam.capture_owner is hook")
		}
		// A blank one signs for anybody, who could then name an owner.
		if p.CaptureOwnerHookSecret == nil || trimSpace(*p.CaptureOwnerHookSecret) == "" { // pragma: allowlist secret
			return fmt.Errorf("pam.capture_owner_hook_secret is required when pam.capture_owner is hook") // pragma: allowlist secret
		}
	}
	if err := requireSecureURL(p.RelayURL, "pam.relay_url"); err != nil {
		return err
	}
	return requireSecureURL(p.CaptureOwnerHookURL, "pam.capture_owner_hook_url")
}

func validateGovernance(g *GovernanceConfig) error {
	checks := []struct {
		u *string
		f string
	}{
		{g.PolicyWebhookURL, "governance.policy_webhook_url"},
		{g.RegistryWebhookURL, "governance.registry_webhook_url"},
		{g.AuthzWebhookURL, "governance.authz_webhook_url"},
		{g.BehavioralAuditURL, "governance.behavioral_audit_url"},
		{g.TelemetryWebhookURL, "governance.telemetry_webhook_url"},
	}
	for _, c := range checks {
		if err := requireSecureURL(c.u, c.f); err != nil {
			return err
		}
	}
	return nil
}

func ptrOr(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}
