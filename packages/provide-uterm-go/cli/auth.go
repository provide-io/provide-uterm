//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"cmp"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaylogin"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// buildAuthenticator selects and constructs the Authenticator for the configured
// auth mode / identity provider, mirroring the Python app factory
// (build_identity_provider + the dev_token setup in app/auth.py):
//
//   - mode "dev_token": mint a dev token and mutate auth → jwt so the standard
//     JWT validator accepts it, then fall through to the local provider. The
//     returned devToken is non-empty; it is never logged, only where it is.
//   - identity_provider "webhook": the delegated webhook identity provider.
//   - otherwise: the local RBAC provider (covers api_key / header / jwt modes).
//
// guard rules on where the webhook is, and trail records who was let in.
func buildAuthenticator(
	cfg *serverconfig.UtermServerConfig,
	apiKeys *serverauth.ApiKeyStore,
	guard *server.EgressGuard,
	trail *audit.Trail,
) (auth serverauth.Authenticator, devToken string, err error) {
	if strings.EqualFold(strings.TrimSpace(cfg.Auth.Mode), "dev_token") {
		if err = serverauth.ValidateDevTokenBind(cfg); err != nil {
			return nil, "", err
		}
		devToken, err = serverauth.SetupDevIDP(&cfg.Auth, serverauth.DevIDPOptions{})
		if err != nil {
			return nil, "", err
		}
		// SetupDevIDP mutated Auth.Mode → "jwt"; fall through to the local provider.
	}
	if err := cmp.Or(serverauth.ValidateStartup(cfg), gatewaylogin.ValidateStartup(cfg)); err != nil {
		return nil, "", err
	}

	if cfg.Auth.IdentityProvider == "webhook" { // which ValidateStartup lets through only with a URL
		secret := ""
		if cfg.Auth.WebhookIDPSecret != nil { // pragma: allowlist secret
			secret = *cfg.Auth.WebhookIDPSecret
		}
		requireSigned := cfg.Auth.WebhookIDPRequireSignedResponse
		wh := serverauth.NewWebhookIdentityProvider(*cfg.Auth.WebhookIDPURL, serverauth.WebhookIDPOptions{
			Secret:                secret,
			TimeoutS:              cfg.Auth.WebhookIDPTimeoutS,
			RequireSignedResponse: &requireSigned,
			ForwardHeaders:        webhookForwardHeaders(cfg),
			ForwardCookies:        webhookForwardCookies(cfg),
			RequireResponseNonce:  cfg.Auth.WebhookIDPRequireResponseNonce,
			Guard:                 guard.Guard,
			AuditHook: func(action string, detail map[string]any) {
				trail.Record(audit.Event{Action: action, Detail: detail})
			},
		})
		return wh, devToken, nil
	}

	local := serverauth.NewLocalIdentityProvider(&cfg.Auth, apiKeys, guard.Guard)
	local.Audit = func(action, principal string, tenant *string, detail map[string]any) {
		trail.Record(audit.Event{Action: action, Principal: principal, TenantID: tenant, Detail: detail})
	}
	return local, devToken, nil
}

// webhookForwardHeaders mirrors build_identity_provider's forward-header set:
// the always-needed auth credentials plus configured extensions (lower-cased).
func webhookForwardHeaders(cfg *serverconfig.UtermServerConfig) serverauth.Set {
	set := serverauth.NewSet(
		"authorization", "x-api-key",
		strings.ToLower(cfg.Auth.PrincipalHeader),
		strings.ToLower(cfg.Auth.RoleHeader),
	)
	for _, h := range cfg.Auth.WebhookIDPForwardHeaders {
		set[strings.ToLower(h)] = struct{}{}
	}
	return set
}

// webhookForwardCookies mirrors build_identity_provider's forward-cookie set.
func webhookForwardCookies(cfg *serverconfig.UtermServerConfig) serverauth.Set {
	set := serverauth.NewSet(cfg.Auth.TokenCookie, cfg.Auth.PrincipalCookie, cfg.Auth.RoleCookie)
	for _, c := range cfg.Auth.WebhookIDPForwardCookies {
		set[c] = struct{}{}
	}
	return set
}
