//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"cmp"
	"slices"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// securityPosture is what a configuration means for the server's security: which of its
// settings relax a control, where it listens, and whether that is safe as a whole. Port of
// app.posture.compute_security_posture.
type securityPosture struct {
	Environment string `json:"environment"`
	BindHost    string `json:"bind_host"`
	IsLoopback  bool   `json:"is_loopback"`
	AuthMode    string `json:"auth_mode"`
	// DevOptOuts are the settings that relax something, and only where they do.
	DevOptOuts         []string `json:"dev_opt_outs"`
	IDPSigningRequired bool     `json:"idp_signing_required"`
	// IDPReplayProtected: an answer of the webhook identity provider is never taken twice
	// by one server.
	IDPReplayProtected bool     `json:"idp_response_replay_protected"`
	AuditChainEnabled  bool     `json:"audit_chain_enabled"`
	Warnings           []string `json:"warnings"`
	// Secure: this is a production server, and nothing is relaxed that anybody on another
	// machine could make use of.
	Secure bool `json:"secure"`
}

func postureOf(config *serverconfig.UtermServerConfig) securityPosture {
	word := func(setting string) string { return strings.ToLower(strings.TrimSpace(setting)) }
	auth, security := &config.Auth, &config.Security
	posture := securityPosture{
		Environment:        config.Environment,
		BindHost:           word(config.Server.Host),
		IsLoopback:         serverconfig.IsLoopbackHost(config.Server.Host),
		AuthMode:           word(cmp.Or(auth.DeclaredMode, auth.Mode)),
		DevOptOuts:         []string{},
		IDPSigningRequired: auth.WebhookIDPRequireSignedResponse,
		IDPReplayProtected: true,
		AuditChainEnabled:  config.Audit.ChainEnabled,
		Warnings:           []string{},
	}
	relaxed := func(setting string) { posture.DevOptOuts = append(posture.DevOptOuts, setting) }
	warn := func(text string) { posture.Warnings = append(posture.Warnings, text) }

	if posture.AuthMode == "dev_token" {
		relaxed("auth.mode=dev_token")
		warn("dev_token auth on a non-loopback bind is refused at startup")
	}
	if word(security.Mode) == "dev" {
		relaxed("security.mode=dev")
		warn("security.mode=dev strips HSTS/CSP/X-Frame-Options")
		if security.DevModeAcknowledged {
			relaxed("security.dev_mode_acknowledged")
		}
	}
	if word(auth.IdentityProvider) == "webhook" {
		if !auth.WebhookIDPRequireSignedResponse {
			relaxed("auth.webhook_idp_require_signed_response=false")
			warn("webhook IdP responses are not signature-verified — a forged response can mint a principal")
		}
		if !auth.WebhookIDPRequireResponseNonce {
			warn("webhook IdP response replay is blocked only by a per-instance cache (not shared across nodes) — " +
				"enable auth.webhook_idp_require_response_nonce for HA / strict request-binding")
		}
	}
	if posture.AuthMode == "header" && auth.HeaderModeAcknowledged {
		relaxed("auth.header_mode_acknowledged")
		warn("header auth trusts X-Uterm-Role headers from callers")
	}
	if auth.AllowAdhocBrowserObservers {
		relaxed("auth.allow_adhoc_browser_observers")
		warn("non-admins may observe unregistered (ad-hoc) workers")
	}
	if !security.BlockPrivateConnectorTargets {
		relaxed("security.block_private_connector_targets=false (connectors may reach internal hosts)")
	}
	if !config.Audit.ChainEnabled {
		warn("audit log is not tamper-evident (audit.chain_enabled=false) — enable the WORM chain for compliance")
	}
	slices.Sort(posture.DevOptOuts)
	posture.Secure = config.Environment == "production" && (posture.IsLoopback || len(posture.DevOptOuts) == 0)
	return posture
}
