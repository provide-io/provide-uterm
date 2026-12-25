//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// minSecretChars is the least a bearer token or an HMAC secret may have: 32
// characters are at least 128 bits in every common encoding.
const minSecretChars = 32

var (
	hmacAlgorithms    = []string{"HS256", "HS384", "HS512"}
	placeholderValues = []string{
		"key", "token", "secret", "secret123", "dummy-token", "dummy-secret",
		"worker-token", "worker-secret", "jwt-secret", "jwt-secret-key",
	}
	placeholderMarkers = []string{
		"change-me", "changeme", "placeholder", "replace-me", "replace_with", "replace-with",
	}
)

// ValidateStartup refuses a configuration under which the server would let in
// callers that it should not. Its errors name settings, never their values. Port
// of _validate_auth_config, _validate_security_config and
// _validate_environment_profile. For auth.mode dev_token, see
// [ValidateDevTokenBind], and call this after [SetupDevIDP].
func ValidateStartup(cfg *serverconfig.UtermServerConfig) error {
	loopback := serverconfig.IsLoopbackHost(cfg.Server.Host)
	mode := strings.ToLower(strings.TrimSpace(cfg.Auth.Mode))
	switch {
	case mode == "dev" || mode == "none":
		return errors.New("auth.mode 'dev' and 'none' have been removed for security reasons: " +
			"use 'dev_token' for local development or 'jwt' for production")
	case mode == "header" && !cfg.Auth.HeaderModeAcknowledged:
		return errors.New("auth.mode='header' requires auth.header_mode_acknowledged=true: it trusts the principal " +
			"and role headers of every caller, which is safe only behind a reverse proxy")
	case mode == "header" && !loopback && len(cfg.Auth.TrustedProxyIPs) == 0:
		return errors.New("auth.mode='header' on a non-loopback bind requires auth.trusted_proxy_ips: " +
			"without it any caller that reaches the listener can claim any role")
	case value(cfg.Auth.WorkerBearerToken) == "":
		return fmt.Errorf("auth.worker_bearer_token is required when auth.mode='%s'", mode)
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
		return errors.New("auth.mode='dev_token' is only permitted when server.host is a loopback address " +
			"(127.0.0.1, localhost, or ::1)")
	}
	return nil
}

func value(text *string) string {
	if text == nil {
		return ""
	}
	return *text
}

// realSecrets refuses secrets that were never set or can be guessed. Port of
// _validate_no_placeholder_auth_values.
func realSecrets(auth *serverconfig.AuthConfig, mode string) error {
	if err := realSecret("auth.worker_bearer_token", value(auth.WorkerBearerToken), true); err != nil {
		return err
	}
	if mode == "jwt" {
		key := strings.TrimSpace(value(auth.JWTPublicKeyPEM))
		shared := !isPEM(key) && slices.ContainsFunc(auth.JWTAlgorithms, func(name string) bool {
			return strings.HasPrefix(algorithm(name), "HS")
		})
		if err := realSecret("auth.jwt_public_key_pem", key, shared); err != nil {
			return err
		}
	}
	if auth.IdentityProvider == "webhook" {
		return realSecret("auth.webhook_idp_secret", value(auth.WebhookIDPSecret), true) // pragma: allowlist secret
	}
	return nil
}

// realSecret judges the secret of setting, its length only when that is what
// keeps it from being guessed. An empty one is for others to refuse.
func realSecret(setting, secret string, measured bool) error {
	text := strings.ToLower(strings.TrimSpace(secret))
	if slices.Contains(placeholderValues, text) || slices.ContainsFunc(placeholderMarkers, func(marker string) bool {
		return strings.Contains(text, marker)
	}) {
		return fmt.Errorf("%s is a known placeholder: set a random secret", setting)
	}
	if length := len([]rune(secret)); measured && 0 < length && length < minSecretChars {
		return fmt.Errorf("%s is shorter than %d characters: set a longer random secret", setting, minSecretChars)
	}
	return nil
}

func isPEM(key string) bool { return strings.HasPrefix(key, "-----BEGIN") }

func algorithm(name string) string { return strings.ToUpper(strings.TrimSpace(name)) }

// usableJWT refuses keys and algorithms that verify nothing, or too much: with
// both an HMAC and a public key accepted, a token signed with the text of that
// public key would verify. Port of _validate_no_jwt_algorithm_confusion.
func usableJWT(auth *serverconfig.AuthConfig) error {
	key, jwks := value(auth.JWTPublicKeyPEM), value(auth.JWTJWKSURL)
	symmetric, asymmetric := false, isPEM(strings.TrimSpace(key)) || jwks != ""
	for _, name := range auth.JWTAlgorithms {
		if algorithm(name) == "NONE" {
			return errors.New("'none' is not permitted in auth.jwt_algorithms")
		}
		hmac := slices.Contains(hmacAlgorithms, algorithm(name))
		symmetric, asymmetric = symmetric || hmac, asymmetric || !hmac
	}
	switch {
	case len(auth.JWTAlgorithms) == 0:
		return errors.New("auth.jwt_algorithms must not be empty when auth.mode='jwt'")
	case key == "" && jwks == "":
		return errors.New("configure auth.jwt_public_key_pem or auth.jwt_jwks_url when auth.mode='jwt'")
	case symmetric && asymmetric:
		return errors.New("auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric algorithms " +
			"or with a public key (PEM or JWKS URL): that lets a token be forged from the public key")
	}
	return nil
}

// hardened refuses, on a bind others can reach, the settings that are there for
// development.
func hardened(cfg *serverconfig.UtermServerConfig) error {
	switch production := cfg.Environment == "production"; {
	case cfg.Security.Mode == "dev" && !cfg.Security.DevModeAcknowledged:
		return errors.New("security.mode='dev' on a non-loopback bind drops HSTS, CSP and X-Frame-Options: " +
			"use 'strict', or set security.dev_mode_acknowledged=true")
	case production && cfg.Auth.WebhookIDPOnFailure == "viewer":
		return errors.New("environment='production' on a non-loopback bind refuses auth.webhook_idp_on_failure='viewer': " +
			"it lets everybody in as a viewer when the identity provider fails")
	case production && cfg.Auth.IdentityProvider == "webhook" && !cfg.Auth.WebhookIDPRequireSignedResponse:
		return errors.New("environment='production' on a non-loopback bind refuses " +
			"auth.webhook_idp_require_signed_response=false: an unsigned answer can be forged")
	}
	return nil
}
