//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

const (
	loopbackBind = "127.0.0.1"
	publicBind   = "0.0.0.0"
	shortSecret  = "hunter2" // pragma: allowlist secret
	publicPEM    = "-----BEGIN PUBLIC KEY-----\nMCow\n-----END PUBLIC KEY-----"
)

type settings = serverconfig.UtermServerConfig

func startupConfig(mode, host string) *settings {
	cfg := serverconfig.DefaultServerConfig()
	worker, key := strings.Repeat("w", 32), strings.Repeat("k", 32)
	cfg.Server.Host, cfg.Auth.Mode = host, mode
	cfg.Auth.WorkerBearerToken, cfg.Auth.JWTPublicKeyPEM = &worker, &key
	cfg.Auth.HeaderModeAcknowledged = true
	return cfg
}

func text(value string) *string { return &value }

// TestValidateStartup: each configuration is refused for the setting named, and
// accepted where none is.
func TestValidateStartup(t *testing.T) {
	keep := func(*settings) {}
	webhook := func(secret string) func(*settings) {
		return func(c *settings) {
			c.Auth.IdentityProvider, c.Auth.WebhookIDPSecret = "webhook", &secret // pragma: allowlist secret
		}
	}
	worker := func(token *string) func(*settings) {
		return func(c *settings) { c.Auth.WorkerBearerToken = token }
	}
	jwt := func(key, jwks string, algorithms ...string) func(*settings) {
		return func(c *settings) {
			c.Auth.JWTPublicKeyPEM, c.Auth.JWTJWKSURL, c.Auth.JWTAlgorithms = &key, &jwks, algorithms
		}
	}
	secret, keys := strings.Repeat("k", 32), "https://idp.example.test/keys"
	for _, row := range []struct {
		name, mode, host string
		change           func(*settings)
		refusedFor       string
	}{
		{"jwt", "jwt", publicBind, keep, ""},
		{"jwt in any case", " JWT ", "::1", keep, ""},
		{"dev", "dev", loopbackBind, keep, "auth.mode"},
		{"none", " None", loopbackBind, keep, "auth.mode"},

		{"header", "header", loopbackBind, keep, ""},
		{"header not acknowledged", "header", loopbackBind, func(c *settings) {
			c.Auth.HeaderModeAcknowledged = false
		}, "auth.header_mode_acknowledged"},
		{"header without a proxy", "header", publicBind, keep, "auth.trusted_proxy_ips"},
		{"header behind a proxy", "header", publicBind, func(c *settings) {
			c.Auth.TrustedProxyIPs = []string{"10.0.0.1"}
		}, ""},

		{"no worker token", "jwt", loopbackBind, worker(nil), "auth.worker_bearer_token"},
		{"an empty worker token", "header", loopbackBind, worker(text("")), "auth.worker_bearer_token"},
		{"a short worker token", "jwt", publicBind, worker(text(strings.Repeat("w", 31))), "auth.worker_bearer_token"},
		{"a placeholder worker token", "jwt", publicBind,
			worker(text("please-ChangeMe-before-you-deploy-this")), "auth.worker_bearer_token"},
		{"a well-known worker token", "jwt", publicBind, worker(text(" Worker-Token ")), "auth.worker_bearer_token"},
		{"a short worker token on loopback", "jwt", loopbackBind, worker(text(shortSecret)), ""},
		{"a short worker token that must be real", "jwt", loopbackBind, func(c *settings) {
			c.Auth.WorkerBearerToken, c.Auth.RequireJWTInProduction = text(shortSecret), true
		}, "auth.worker_bearer_token"},
		{"a short JWT secret", "jwt", publicBind, jwt(shortSecret, "", " hs256"), "auth.jwt_public_key_pem"},
		{"a well-known JWT secret", "jwt", publicBind, jwt("jwt-secret", "", "HS256"), "auth.jwt_public_key_pem"},
		{"a short public key", "jwt", publicBind, jwt("-----BEGIN PUBLIC KEY", "", "RS256"), ""},
		{"a JWT secret nobody uses", "header", publicBind, func(c *settings) {
			c.Auth.TrustedProxyIPs, c.Auth.JWTPublicKeyPEM = []string{"10.0.0.1"}, text(shortSecret)
		}, ""},
		{"a short webhook secret", "jwt", publicBind, webhook(shortSecret), "auth.webhook_idp_secret"},
		{"a long webhook secret", "jwt", publicBind, webhook(strings.Repeat("s", 32)), ""},
		{"a webhook secret nobody uses", "jwt", publicBind, func(c *settings) {
			c.Auth.WebhookIDPSecret = text(shortSecret)
		}, ""},

		{"no algorithm", "jwt", loopbackBind, jwt(secret, ""), "auth.jwt_algorithms"},
		{"algorithm none", "jwt", loopbackBind, jwt(secret, "", "HS256", " None "), "auth.jwt_algorithms"},
		{"no key", "jwt", loopbackBind, jwt("", "", "HS256"), "auth.jwt_public_key_pem"},
		{"two families", "jwt", loopbackBind, jwt(secret, "", "HS256", "RS256"), "auth.jwt_algorithms"},
		{"an HMAC with a public key", "jwt", loopbackBind, jwt("\n"+publicPEM, "", "HS512"), "auth.jwt_algorithms"},
		{"an HMAC with an SSH key", "jwt", loopbackBind, jwt("ssh-rsa AAAAB3NzaC1yc2E= idp", "", "HS256"), "auth.jwt_algorithms"},
		{"an HMAC with a key set", "jwt", loopbackBind, jwt("", keys, "HS384"), "auth.jwt_algorithms"},
		{"a public key", "jwt", publicBind, jwt(publicPEM, "", "RS256", "ES256"), ""},
		{"a key set", "jwt", publicBind, jwt("", keys, "RS256"), ""},

		{"relaxed headers", "jwt", publicBind, func(c *settings) { c.Security.Mode = "dev" }, "security.mode"},
		{"relaxed headers on loopback", "jwt", loopbackBind, func(c *settings) { c.Security.Mode = "dev" }, ""},
		{"relaxed headers acknowledged", "jwt", publicBind, func(c *settings) {
			c.Security.Mode, c.Security.DevModeAcknowledged = "dev", true
		}, ""},
		{"an identity provider that fails open", "jwt", publicBind, func(c *settings) {
			c.Auth.WebhookIDPOnFailure = "viewer"
		}, "auth.webhook_idp_on_failure"},
		{"one that fails open in development", "jwt", publicBind, func(c *settings) {
			c.Environment, c.Auth.WebhookIDPOnFailure = "dev", "viewer"
		}, ""},
		{"unsigned identities", "jwt", publicBind, func(c *settings) {
			webhook(strings.Repeat("s", 32))(c)
			c.Auth.WebhookIDPRequireSignedResponse = false
		}, "auth.webhook_idp_require_signed_response"},
		{"unsigned identities nobody asks for", "jwt", publicBind, func(c *settings) {
			c.Auth.WebhookIDPRequireSignedResponse = false
		}, ""},
	} {
		cfg := startupConfig(row.mode, row.host)
		row.change(cfg)
		err := ValidateStartup(cfg)
		if row.refusedFor == "" {
			if err != nil {
				t.Errorf("%s: %v", row.name, err)
			}
			continue
		}
		if err == nil || !strings.Contains(err.Error(), row.refusedFor) {
			t.Errorf("%s: %v, want a refusal for %s", row.name, err, row.refusedFor)
		} else if strings.Contains(err.Error(), shortSecret) {
			t.Errorf("%s: the secret is repeated: %v", row.name, err)
		}
	}
}

func TestDevTokenStaysOnLoopback(t *testing.T) {
	for host, ok := range map[string]bool{"localhost": true, "::1": true, publicBind: false, "127.0.0.2": false} {
		if err := ValidateDevTokenBind(startupConfig("dev_token", host)); (err == nil) != ok {
			t.Errorf("%s: %v", host, err)
		}
	}
}
