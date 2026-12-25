//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"fmt"
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// minSecretChars is the least a bearer token or an HMAC secret may have: 32
// characters are at least 128 bits in every common encoding.
const minSecretChars = 32

var (
	hmacAlgorithms    = []string{"hs256", "hs384", "hs512"}
	placeholderValues = []string{
		"key", "token", "secret", "secret123", "dummy-token", "dummy-secret",
		"worker-token", "worker-secret", "jwt-secret", "jwt-secret-key",
	}
	placeholderMarkers = []string{
		"change-me", "changeme", "placeholder", "replace-me", "replace_with", "replace-with",
	}
)

// refuse returns the reference's words, which are sentences and end like them.
func refuse(format string, args ...any) error { return fmt.Errorf(format, args...) }

const highEntropy = "Use at least 32 chars of high-entropy material " +
	"(e.g. `python -c 'import secrets; print(secrets.token_urlsafe(32))'`)."

// authModes are the values of auth.mode.
var authModes = []string{"dev_token", "jwt", "header", "api_key", "webhook"}

// ValidateStartup refuses a configuration under which the server would let in
// callers that it should not. Its errors name settings, never their values. Port
// of _validate_auth_config, _validate_security_config and
// _validate_environment_profile. For auth.mode dev_token, see
// [ValidateDevTokenBind], and call this after [SetupDevIDP].
func ValidateStartup(cfg *serverconfig.UtermServerConfig) error {
	loopback := serverconfig.IsLoopbackHost(cfg.Server.Host)
	mode := normalized(cfg.Auth.Mode)
	switch {
	case mode == "dev" || mode == "none":
		return refuse("AUTH_MODE=dev and 'none' have been removed for security reasons. " +
			"Use 'dev_token' for local development or 'jwt' for production.")
	case !slices.Contains(authModes, mode):
		return refuse("auth.mode must be one of '%s'; got: %s", strings.Join(authModes, "', '"), screen.PyStrRepr(mode))
	case mode == "header" && !cfg.Auth.HeaderModeAcknowledged:
		return refuse("auth.mode='header' requires auth.header_mode_acknowledged=true. " +
			"This mode trusts X-Principal/X-Role from all callers — only safe behind a reverse proxy.")
	case mode == "header" && !loopback && len(cfg.Auth.TrustedProxyIPs) == 0:
		return refuse("auth.mode='header' on a non-loopback bind ('%s') requires auth.trusted_proxy_ips to be set "+
			"to the source IP(s) of the trusted reverse proxy/load balancer.  Without an IP allowlist, any caller "+
			"that can reach the listener can claim any role via X-Uterm-Role.", normalized(cfg.Server.Host))
	case isBlank(cfg.Auth.WorkerBearerToken):
		return refuse("auth.worker_bearer_token is required when auth.mode='%s'", mode)
	case cfg.Auth.IdentityProvider == "webhook" && isBlank(cfg.Auth.WebhookIDPURL):
		return refuse("auth.webhook_idp_url is required when auth.identity_provider='webhook'")
	}
	if !loopback || cfg.Auth.RequireJWTInProduction {
		if err := realSecrets(&cfg.Auth, mode); err != nil {
			return err
		}
	}
	if mode == "jwt" {
		if err := usableJWT(&cfg.Auth); err != nil {
			return err
		}
	}
	if loopback {
		return nil
	}
	return hardened(cfg)
}

// ValidateDevTokenBind refuses auth.mode dev_token where others can reach the
// server: its token opens everything to whoever reads one file.
func ValidateDevTokenBind(cfg *serverconfig.UtermServerConfig) error {
	if !serverconfig.IsLoopbackHost(cfg.Server.Host) {
		return refuse("auth.mode='dev_token' is only permitted when server.host is a loopback address "+
			"(127.0.0.1, localhost, or ::1). Got: %s", normalized(cfg.Server.Host))
	}
	return nil
}

func normalized(text string) string { return strings.ToLower(strip(text)) }

func value(text *string) string {
	if text == nil {
		return ""
	}
	return *text
}

// realSecrets refuses secrets that were never set or can be guessed. An empty
// one is for others to refuse. Port of _validate_no_placeholder_auth_values.
func realSecrets(auth *serverconfig.AuthConfig, mode string) error {
	worker, key, idp := value(auth.WorkerBearerToken), value(auth.JWTPublicKeyPEM), value(auth.WebhookIDPSecret)
	switch {
	case isPlaceholder(worker):
		return refuse("auth.worker_bearer_token uses a known placeholder value when auth.mode='%s'. "+
			"Set a high-entropy runtime token.", mode)
	case isShort(worker):
		return refuse("auth.worker_bearer_token is shorter than %d characters when auth.mode='%s' on a "+
			"non-loopback host. "+highEntropy, minSecretChars, mode)
	case mode == "jwt" && isPlaceholder(key):
		return refuse("auth.jwt_public_key_pem uses a known placeholder value when auth.mode='jwt'. " +
			"Set a real JWT public key or HS256 shared secret.")
	case mode == "jwt" && isShort(strip(key)) && isSigningSecret(strip(key), auth.JWTAlgorithms):
		return refuse("auth.jwt_public_key_pem is an HMAC shared secret shorter than %d characters. "+
			"RFC 8725 §3.5 requires HS256 keys ≥256 bits — use a longer secret or switch "+
			"to an asymmetric algorithm (RS256/ES256).", minSecretChars)
	case auth.IdentityProvider == "webhook" && isPlaceholder(idp):
		return refuse("auth.webhook_idp_secret uses a known placeholder value. Set a high-entropy runtime secret.")
	case auth.IdentityProvider == "webhook" && isShort(idp):
		return refuse("auth.webhook_idp_secret is shorter than %d characters when auth.identity_provider='webhook' "+
			"on a non-loopback host. "+highEntropy, minSecretChars)
	}
	return nil
}

func isPlaceholder(secret string) bool {
	text := normalized(secret)
	return slices.Contains(placeholderValues, text) || slices.ContainsFunc(placeholderMarkers, func(marker string) bool {
		return strings.Contains(text, marker)
	})
}

func isShort(secret string) bool {
	return secret != "" && utf8.RuneCountInString(secret) < minSecretChars
}

func isSigningSecret(key string, algorithms []string) bool {
	return !strings.HasPrefix(key, "-----BEGIN") && slices.ContainsFunc(algorithms, func(name string) bool {
		return strings.HasPrefix(normalized(name), "hs")
	})
}

// usableJWT refuses keys and algorithms that verify nothing, or too much: with
// both an HMAC and a public key accepted, a token signed with the text of that
// public key would verify. Port of _validate_no_jwt_algorithm_confusion.
func usableJWT(auth *serverconfig.AuthConfig) error {
	jwks := value(auth.JWTJWKSURL) != ""
	symmetric, asymmetric := false, jwks || isPublicKeyText(value(auth.JWTPublicKeyPEM))
	unsigned := false
	for _, name := range auth.JWTAlgorithms {
		hmac := slices.Contains(hmacAlgorithms, normalized(name))
		symmetric, asymmetric = symmetric || hmac, asymmetric || !hmac
		unsigned = unsigned || normalized(name) == "none"
	}
	switch {
	case len(auth.JWTAlgorithms) == 0:
		return refuse("auth.jwt_algorithms must not be empty when auth.mode='jwt'")
	case unsigned:
		return refuse("'none' is not permitted in auth.jwt_algorithms")
	case isBlank(auth.JWTPublicKeyPEM) && !jwks:
		return refuse("configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'")
	case symmetric && asymmetric:
		return refuse("auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric " +
			"algorithms or an asymmetric verification key (PEM public key / JWKS URL). Accepting " +
			"both enables JWT algorithm-confusion forgery — use only HMAC or only asymmetric algorithms.")
	}
	return nil
}

// hardened refuses, on a bind others can reach, the settings that are there for
// development.
func hardened(cfg *serverconfig.UtermServerConfig) error {
	switch production := cfg.Environment == "production"; {
	case cfg.Security.Mode == "dev" && !cfg.Security.DevModeAcknowledged:
		return refuse("security.mode='dev' on a non-loopback bind ('%s') strips HSTS/CSP/"+
			"X-Frame-Options, disabling clickjacking/transport/content-injection protection. "+
			"Use security.mode='strict', or set security.dev_mode_acknowledged=true to "+
			"intentionally serve the relaxed header set on a routable host.", normalized(cfg.Server.Host))
	case production && cfg.Auth.WebhookIDPOnFailure == "viewer":
		return refuse("environment='production' on a non-loopback bind refuses " +
			"auth.webhook_idp_on_failure='viewer': this fails open to an anonymous " +
			"viewer principal whenever the webhook IdP errors (timeout, HTTP error, " +
			"network down). Use auth.webhook_idp_on_failure='deny', or set " +
			"environment='dev' to intentionally accept the fail-open behaviour.")
	case production && cfg.Auth.IdentityProvider == "webhook" && !cfg.Auth.WebhookIDPRequireSignedResponse:
		return refuse("environment='production' on a non-loopback bind refuses " +
			"auth.identity_provider='webhook' with auth.webhook_idp_require_signed_response=false: " +
			"an unsigned IdP response can be forged in transit to mint any principal. Set " +
			"auth.webhook_idp_require_signed_response=true (with auth.webhook_idp_secret), or set " +
			"environment='dev' to intentionally accept the unverified-response behaviour.")
	}
	return nil
}
