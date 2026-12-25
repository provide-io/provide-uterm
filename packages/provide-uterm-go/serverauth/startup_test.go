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
	webhook := func(c *settings) { c.Auth.IdentityProvider = "webhook" }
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
