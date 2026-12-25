//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"math"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fanout"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// PolicyWebhook asks governance.policy_webhook_url what may be typed, into one
// session or into a fan-out group. Whatever is no clear yes, no answer among it,
// is a no. Port of ext.WebhookPolicyGate and ext.WebhookFanOutPolicyGate.
type PolicyWebhook struct {
	webhook  *serverauth.SignedWebhook
	redactor *hub.StreamRedactor
}

var (
	_ hub.PolicyGate    = (*PolicyWebhook)(nil)
	_ fanout.PolicyGate = (*PolicyWebhook)(nil)
)

// NewPolicyWebhook is the gate cfg asks for, or nil when it asks for none. Its
// requests leave through guard.
func NewPolicyWebhook(cfg *serverconfig.UtermServerConfig, guard *egress.Guard, now func() float64) *PolicyWebhook {
	g := cfg.Governance
	if !configured(g.PolicyWebhookURL) {
		return nil
	}
	secret := ""
	if g.PolicyWebhookSecret != nil { // pragma: allowlist secret
		secret = *g.PolicyWebhookSecret
	}
	webhook := serverauth.NewSignedWebhook(*g.PolicyWebhookURL, secret, g.PolicyWebhookTimeoutS, guard)
	webhook.Now = now
	return &PolicyWebhook{webhook: webhook, redactor: hub.NewStreamRedactor(hub.DefaultRules())}
}

func configured(url *string) bool { return url != nil && *url != "" }

// InterceptInput implements hub.PolicyGate. The webhook is somebody else's
// machine, so secrets are taken out of what was typed.
func (p *PolicyWebhook) InterceptInput(
	ctx context.Context, data string, pc hub.PolicyContext,
) (hub.PolicyDecision, error) {
	answer := p.ask(ctx, pc, map[string]any{"action": pc.Action, "data": p.redactor.Redact(data)})
	if _, decides := answer["action"]; !decides && answer["allow"] == true {
		return hub.AllowDecision(), nil
	}
	return policyDecision(answer), nil
}

// InterceptFanout implements fanout.PolicyGate.
func (p *PolicyWebhook) InterceptFanout(
	ctx context.Context, command string, pc hub.PolicyContext, groupID string,
) hub.PolicyDecision {
	return policyDecision(p.ask(ctx, pc, map[string]any{"command": p.redactor.Redact(command), "group_id": groupID}))
}

// ask posts payload with who asks, and returns the answer, nil when there is
// none to act on.
func (p *PolicyWebhook) ask(ctx context.Context, pc hub.PolicyContext, payload map[string]any) map[string]any {
	payload["worker_id"], payload["client_id"], payload["role"] = pc.WorkerID, pc.ClientID, pc.Role
	payload["metadata"] = pc.Metadata
	body, err := json.Marshal(payload)
	if err != nil {
		return nil
	}
	// A map, because encoding/json matches a struct's fields in any letter case.
	var answer map[string]any
	if !p.webhook.Ask(ctx, body, &answer) {
		return nil
	}
	return answer
}

// policyDecision reads a decision. One with a field that cannot be used denies.
// Port of ext.PolicyDecision.
func policyDecision(answer map[string]any) hub.PolicyDecision {
	denied := hub.PolicyDecision{Action: "deny", TimeoutS: hub.AllowDecision().TimeoutS}
	decision := denied
	switch action := answer["action"]; action {
	case "allow", "deny", "hold":
		decision.Action = action.(string)
	default:
		return denied
	}
	if timeout, given := answer["timeout_s"]; given {
		seconds, ok := timeout.(float64)
		if !ok || seconds != math.Trunc(seconds) || math.Abs(seconds) > math.MaxInt32 {
			return denied
		}
		decision.TimeoutS = int(seconds)
	}
	var usable [2]bool
	decision.RequestID, usable[0] = optionalText(answer["request_id"])
	decision.Reason, usable[1] = optionalText(answer["reason"])
	if !usable[0] || !usable[1] {
		return denied
	}
	return decision
}

// optionalText reads a string or null; ok=false when it is neither.
func optionalText(value any) (text *string, ok bool) {
	if value == nil {
		return nil, true
	}
	given, ok := value.(string)
	return &given, ok
}
