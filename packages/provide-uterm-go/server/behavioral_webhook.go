//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// BehavioralAuditWebhook asks governance.behavioral_audit_url whether somebody
// who types as they do may stay connected. Port of
// ext.WebhookBehavioralAuditGate.
type BehavioralAuditWebhook struct {
	webhook *serverauth.SignedWebhook
	// failed is the decision when there is none.
	failed hub.PolicyDecision
}

var _ hub.BehavioralAuditGate = (*BehavioralAuditWebhook)(nil)

// NewBehavioralAuditWebhook is the gate cfg asks for, or nil when it asks for
// none. Its requests leave through guard.
func NewBehavioralAuditWebhook(
	cfg *serverconfig.UtermServerConfig, guard *egress.Guard, now func() float64,
) *BehavioralAuditWebhook {
	g := cfg.Governance
	if !configured(g.BehavioralAuditURL) {
		return nil
	}
	failed := policyDecision(nil)
	if g.BehavioralFailOpen {
		failed = hub.AllowDecision()
	}
	return &BehavioralAuditWebhook{
		webhook: governanceWebhook(*g.BehavioralAuditURL, g.BehavioralAuditSecret, 0, guard, now),
		failed:  failed,
	}
}

// AuditConnection implements hub.BehavioralAuditGate.
func (b *BehavioralAuditWebhook) AuditConnection(
	ctx context.Context, h hub.ConnectionHeuristics, pc hub.PolicyContext, th hub.BehavioralThresholds,
) (hub.PolicyDecision, error) {
	body, err := json.Marshal(map[string]any{
		"worker_id":         pc.WorkerID,
		"client_id":         pc.ClientID,
		"tenant_id":         pc.TenantID,
		"session_tenant_id": pc.SessionTenantID,
		"heuristics":        map[string]any{"cps": h.CPS, "jitter": h.Jitter, "timestamp": h.Timestamp},
		"thresholds":        map[string]any{"max_cps": th.MaxCPS, "min_jitter": th.MinJitter},
		"metadata":          pc.Metadata,
	})
	if err != nil {
		return b.failed, nil
	}
	answer, err := b.webhook.Post(ctx, body)
	if err != nil || answer.Status != http.StatusOK {
		return b.failed, nil
	}
	if !answer.Signed {
		// Failing open is for a gate that could not answer. A 200 nobody signed
		// is an answer somebody else gave.
		return policyDecision(nil), nil
	}
	var said map[string]any
	_ = boundedjson.Unmarshal(answer.Body, &said) // no object says no decision
	if decision, ok := readDecision(said); ok {
		return decision, nil
	}
	return b.failed, nil
}
