//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// WebhookAuthorizationProvider ports Python WebhookAuthorizationProvider:
// every decision is delegated to an external webhook. When Secret is non-empty,
// responses must carry a valid X-Uterm-Signature (fail closed on unsigned allow).
type WebhookAuthorizationProvider struct {
	URL                   string
	Secret                string
	TimeoutS              float64
	RequireSignedResponse bool
	Now                   func() float64
	client                *egress.WebhookClient
}

// NewWebhookAuthorizationProvider builds a provider. requireSigned defaults true
// when secret is non-empty (parity with Python). A nil guard is one with the
// defaults.
func NewWebhookAuthorizationProvider(url, secret string, timeoutS float64, guard *egress.Guard) *WebhookAuthorizationProvider {
	if timeoutS <= 0 {
		timeoutS = 2.0
	}
	return &WebhookAuthorizationProvider{
		URL:                   url,
		Secret:                secret,
		TimeoutS:              timeoutS,
		RequireSignedResponse: strings.TrimSpace(secret) != "",
		Now:                   wallClock,
		client:                guard.WebhookClient(time.Duration(timeoutS * float64(time.Second))),
	}
}

func (w *WebhookAuthorizationProvider) signedHeaders(body []byte) http.Header {
	h := make(http.Header)
	h.Set("Content-Type", "application/json")
	if strings.TrimSpace(w.Secret) != "" {
		ts := strconv.FormatFloat(w.Now(), 'f', -1, 64)
		h.Set("X-Uterm-Timestamp", ts)
		h.Set("X-Uterm-Signature", BuildWebhookSignature(w.Secret, body, ts))
	}
	return h
}

func (w *WebhookAuthorizationProvider) responseSignatureOK(body []byte, hdr http.Header) bool {
	if !w.RequireSignedResponse {
		return true
	}
	now := w.Now()
	return VerifyWebhookSignature(
		w.Secret, body, hdr.Get("X-Uterm-Signature"), hdr.Get("X-Uterm-Timestamp"), DefaultMaxAgeS, &now)
}

// ask posts body and decodes the answer into into. It reports false, which every
// caller reads as the least privilege, unless the webhook is one the egress
// guard allows and answers 200 under a signature that verifies.
func (w *WebhookAuthorizationProvider) ask(body []byte, into any) bool {
	req, err := http.NewRequestWithContext(context.Background(), http.MethodPost, w.URL, bytes.NewReader(body))
	if err != nil {
		return false
	}
	req.Header = w.signedHeaders(body)
	resp, err := w.client.Do(req)
	if err != nil {
		return false
	}
	defer func() { _ = resp.Body.Close() }()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil || resp.StatusCode != http.StatusOK || !w.responseSignatureOK(raw, resp.Header) {
		return false
	}
	return json.Unmarshal(raw, into) == nil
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
			"roles":      roles,
			"scopes":     scopes,
			"claims":     p.Claims,
		},
		"action":  action,
		"context": extra,
	}
	body, err := json.Marshal(payload)
	if err != nil {
		return false
	}
	// A map, because encoding/json matches a struct's fields in any letter case.
	var parsed map[string]any
	return w.ask(body, &parsed) && parsed["allow"] == true
}

// CapabilitiesFor posts action=capabilities; empty on error.
func (w *WebhookAuthorizationProvider) CapabilitiesFor(p *Principal) Set {
	if p == nil {
		return NewSet()
	}
	payload := map[string]any{
		"subject_id": p.SubjectID,
		"action":     "capabilities",
	}
	// Only string values: json.Marshal cannot fail.
	body, _ := json.Marshal(payload)
	var parsed struct {
		Capabilities []string `json:"capabilities"`
	}
	if !w.ask(body, &parsed) {
		return NewSet()
	}
	return NewSet(parsed.Capabilities...)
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
			"roles":      roles,
		},
		"session_id": sid,
		"action":     "resolve_role",
	}
	// Only string / []string values: json.Marshal cannot fail.
	body, _ := json.Marshal(payload)
	var parsed struct {
		Role string `json:"role"`
	}
	if !w.ask(body, &parsed) {
		return "viewer"
	}
	switch strings.ToLower(strings.TrimSpace(parsed.Role)) {
	case "admin", "operator", "viewer":
		return strings.ToLower(strings.TrimSpace(parsed.Role))
	default:
		return "viewer"
	}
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
