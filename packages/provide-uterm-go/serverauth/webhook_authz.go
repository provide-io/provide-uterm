//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// WebhookAuthorizationProvider ports Python WebhookAuthorizationProvider:
// every decision is delegated to an external webhook, and an answer that does
// not verify (see [SignedWebhook]) is the least privilege.
type WebhookAuthorizationProvider struct {
	SignedWebhook
	// unanswered is told of each question that got no answer; nil for nobody.
	unanswered func(question string)
}

// NewWebhookAuthorizationProvider builds a provider. A nil guard is one with the
// defaults.
func NewWebhookAuthorizationProvider(url, secret string, timeoutS float64, guard *egress.Guard) *WebhookAuthorizationProvider {
	return &WebhookAuthorizationProvider{SignedWebhook: *NewSignedWebhook(url, secret, timeoutS, guard)}
}

// hearing is w with unanswered told of each question that gets no answer.
func (w *WebhookAuthorizationProvider) hearing(unanswered func(question string)) *WebhookAuthorizationProvider {
	heard := *w
	heard.unanswered = unanswered
	return &heard
}

// ask is what the webhook answers to payload, nil if it gives no answer: one that is
// away or fails, whose signature is not its own or that says nothing. What it says is a
// map, because encoding/json matches a struct's fields in any letter case.
func (w *WebhookAuthorizationProvider) ask(action string, payload map[string]any) map[string]any {
	payload["action"] = action
	var said map[string]any
	body, err := json.Marshal(payload)
	if (err != nil || !w.Ask(context.Background(), body, &said) || said == nil) && w.unanswered != nil {
		w.unanswered(action)
	}
	return said
}

func (w *WebhookAuthorizationProvider) check(p *Principal, action string, extra map[string]any) bool {
	if p == nil {
		return false
	}
	roles := make([]string, 0, len(p.Roles))
	for r := range p.Roles {
		roles = append(roles, r)
	}
	scopes := make([]string, 0, len(p.Scopes))
	for s := range p.Scopes {
		scopes = append(scopes, s)
	}
	if extra == nil {
		extra = map[string]any{}
	}
	payload := map[string]any{
		"principal": map[string]any{
			"subject_id": p.SubjectID,
			"tenant_id":  p.TenantID,
			"roles":      roles,
			"scopes":     scopes,
			"claims":     p.Claims,
		},
		"context": extra,
	}
	return w.ask(action, payload)["allow"] == true
}

// CapabilitiesFor posts action=capabilities; empty on error.
func (w *WebhookAuthorizationProvider) CapabilitiesFor(p *Principal) Set {
	if p == nil {
		return NewSet()
	}
	payload := map[string]any{
		"subject_id": p.SubjectID,
		"tenant_id":  p.TenantID,
	}
	capabilities := NewSet()
	listed, _ := w.ask("capabilities", payload)["capabilities"].([]any)
	for _, one := range listed {
		if name, is := one.(string); is {
			capabilities[name] = struct{}{}
		}
	}
	return capabilities
}

func (w *WebhookAuthorizationProvider) HasCapability(p *Principal, capability string) bool {
	return w.check(p, capability, nil)
}

func (w *WebhookAuthorizationProvider) IsAdmin(p *Principal) bool {
	return w.check(p, "admin", nil)
}

func (w *WebhookAuthorizationProvider) IsOwner(p *Principal, session *serverconfig.SessionDefinition) bool {
	sid := ""
	if session != nil {
		sid = session.SessionID
	}
	return w.check(p, "session.owner", map[string]any{"session_id": sid})
}

func (w *WebhookAuthorizationProvider) CanReadSession(p *Principal, session *serverconfig.SessionDefinition) bool {
	sid := ""
	if session != nil {
		sid = session.SessionID
	}
	return w.check(p, "session.read", map[string]any{"session_id": sid})
}

func (w *WebhookAuthorizationProvider) CanReadRecording(p *Principal, session *serverconfig.SessionDefinition) bool {
	sid := ""
	if session != nil {
		sid = session.SessionID
	}
	return w.check(p, "session.recording.read", map[string]any{"session_id": sid})
}

func (w *WebhookAuthorizationProvider) CanCreateSession(p *Principal) bool {
	return w.check(p, "session.control.create", nil)
}

func (w *WebhookAuthorizationProvider) CanMutateSession(p *Principal, session *serverconfig.SessionDefinition, action string) bool {
	sid := ""
	if session != nil {
		sid = session.SessionID
	}
	return w.check(p, action, map[string]any{"session_id": sid})
}

func (w *WebhookAuthorizationProvider) CanReadProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	pid := ""
	if profile != nil {
		pid = profile.ProfileID
	}
	return w.check(p, "profile.read", map[string]any{"profile_id": pid})
}

func (w *WebhookAuthorizationProvider) CanMutateProfile(p *Principal, profile *serverconfig.ConnectionProfile) bool {
	pid := ""
	if profile != nil {
		pid = profile.ProfileID
	}
	return w.check(p, "profile.mutate", map[string]any{"profile_id": pid})
}

func (w *WebhookAuthorizationProvider) ResolveBrowserRole(p *Principal, session *serverconfig.SessionDefinition) string {
	if p == nil {
		return "viewer"
	}
	roles := make([]string, 0, len(p.Roles))
	for r := range p.Roles {
		roles = append(roles, r)
	}
	sid := ""
	if session != nil {
		sid = session.SessionID
	}
	payload := map[string]any{
		"principal": map[string]any{
			"subject_id": p.SubjectID,
			"tenant_id":  p.TenantID,
			"roles":      roles,
		},
		"session_id": sid,
	}
	role, _ := w.ask("resolve_role", payload)["role"].(string)
	role = strings.ToLower(strings.TrimSpace(role))
	if slices.Contains(browserRoles, role) {
		return role
	}
	return "viewer"
}

// Ensure interface compliance.
var _ AuthorizationProvider = (*WebhookAuthorizationProvider)(nil)

// NewAuthorizationServiceFromConfig picks local RBAC or webhook authz, whose
// requests leave through guard.
func NewAuthorizationServiceFromConfig(cfg *serverconfig.UtermServerConfig, guard *egress.Guard) *AuthorizationService {
	if cfg == nil || cfg.Governance.AuthzWebhookURL == nil || strings.TrimSpace(*cfg.Governance.AuthzWebhookURL) == "" {
		return NewAuthorizationService()
	}
	g := cfg.Governance
	hmacKey := derefStr(g.AuthzWebhookSecret)
	timeout := g.AuthzWebhookTimeoutS
	p := NewWebhookAuthorizationProvider(*g.AuthzWebhookURL, hmacKey, timeout, guard)
	return NewAuthorizationServiceWith(p)
}

func derefStr(p *string) string {
	if p == nil {
		return ""
	}
	return *p
}

// String for debugging.
func (w *WebhookAuthorizationProvider) String() string {
	return fmt.Sprintf("WebhookAuthorizationProvider(%s)", w.URL)
}
