//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"fmt"
	"path/filepath"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

const (
	loopbackBind = "127.0.0.1"
	publicBind   = "0.0.0.0"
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

// TestAuthStartupCorpus replays security_identity_golden.json § auth_startup:
// which settings a server starts with, and what it says of the others.
func TestAuthStartupCorpus(t *testing.T) {
	var rows []struct {
		Host  string
		Auth  map[string]any
		Error *string
	}
	securityCorpus(t, "auth_startup", &rows)
	for _, row := range rows {
		err := startAuth(t, map[string]any{
			"server": map[string]any{"host": row.Host}, "auth": row.Auth, "environment": "dev", // the rows are about auth alone
		})
		want := ""
		if row.Error != nil {
			want = strings.TrimPrefix(*row.Error, "Value error, ") // pydantic's words
		}
		if got := fmt.Sprint(err); (err == nil) != (row.Error == nil) || err != nil && got != want {
			t.Errorf("host %q, %v:\n got %v\nwant %s", row.Host, row.Auth, err, want)
		}
	}
}

// A server that is to ask an identity provider, and was not told which, does not
// start: nobody would notice that it judges callers by itself.
func TestAnIdentityProviderNeedsAURL(t *testing.T) {
	blank, url := " ", "https://idp.example.test/resolve"
	for _, row := range []struct {
		provider string
		url      *string
		starts   bool
	}{
		{"webhook", nil, false}, {"webhook", new(""), false}, {"webhook", &blank, false},
		{"webhook", &url, true}, {"local", nil, true}, {"local", &url, true},
	} {
		for _, host := range []string{loopbackBind, publicBind} {
			for _, mode := range []string{"jwt", "header", "api_key", "webhook"} {
				cfg := startupConfig(mode, host)
				cfg.Auth.TrustedProxyIPs = []string{"10.0.0.1"}
				cfg.Auth.IdentityProvider, cfg.Auth.WebhookIDPURL = row.provider, row.url
				err := ValidateStartup(cfg)
				if (err == nil) != row.starts || err != nil && !strings.Contains(err.Error(), "auth.webhook_idp_url is required") {
					t.Errorf("%s at %v, %s on %s: %v", row.provider, row.url, mode, host, err)
				}
			}
		}
	}
}

// startAuth is what a server does with its auth settings before it serves.
func startAuth(t *testing.T, mapping map[string]any) error {
	t.Helper()
	cfg, err := serverconfig.ConfigFromMapping(mapping)
	if err != nil {
		return err
	}
	if cfg.Auth.Mode == "dev_token" {
		if err := ValidateDevTokenBind(cfg); err != nil {
			return err
		}
		if _, err := SetupDevIDP(&cfg.Auth, DevIDPOptions{TokenPath: filepath.Join(t.TempDir(), "token")}); err != nil {
			t.Fatal(err)
		}
	}
	return ValidateStartup(cfg)
}

// What a bind that others can reach refuses beyond the credentials.
func TestARoutableBindRefusesDevelopmentSettings(t *testing.T) {
	idp := "https://idp.example.test/resolve"
	webhook := func(c *settings) { c.Auth.IdentityProvider, c.Auth.WebhookIDPURL = "webhook", &idp }
	for _, row := range []struct {
		name, host string
		change     func(*settings)
		refusedFor string
	}{
		{"nothing", publicBind, func(*settings) {}, ""},
		{"relaxed headers", publicBind, func(c *settings) { c.Security.Mode = "dev" }, "security.mode='dev' on a non-loopback bind ('0.0.0.0')"},
		{"relaxed headers on loopback", loopbackBind, func(c *settings) { c.Security.Mode = "dev" }, ""},
		{"relaxed headers acknowledged", publicBind, func(c *settings) {
			c.Security.Mode, c.Security.DevModeAcknowledged = "dev", true
		}, ""},
		{"an identity provider that fails open", publicBind, func(c *settings) {
			c.Auth.WebhookIDPOnFailure = "viewer"
		}, "auth.webhook_idp_on_failure='viewer'"},
		{"one that fails open in development", publicBind, func(c *settings) {
			c.Environment, c.Auth.WebhookIDPOnFailure = "dev", "viewer"
		}, ""},
		{"unsigned identities", publicBind, func(c *settings) {
			webhook(c)
			c.Auth.WebhookIDPRequireSignedResponse = false
		}, "auth.webhook_idp_require_signed_response=false"},
		{"signed identities", publicBind, webhook, ""},
		{"unsigned identities nobody asks for", publicBind, func(c *settings) {
			c.Auth.WebhookIDPRequireSignedResponse = false
		}, ""},
	} {
		cfg := startupConfig("jwt", row.host)
		row.change(cfg)
		if err := ValidateStartup(cfg); (err == nil) != (row.refusedFor == "") ||
			err != nil && !strings.Contains(err.Error(), row.refusedFor) {
			t.Errorf("%s: %v, want a refusal for %q", row.name, err, row.refusedFor)
		}
	}
}
