//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"math"
	"regexp"
	"slices"
	"sync"
	"time"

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
	webhook *serverauth.SignedWebhook
	mu      sync.Mutex
	answers map[[32]byte]*outputAnswer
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
	return &PolicyWebhook{
		webhook: governanceWebhook(*g.PolicyWebhookURL, g.PolicyWebhookSecret, g.PolicyWebhookTimeoutS, guard, now),
	}
}

// NewOutputPolicyGate selects per-reader output rules independently of input.
func NewOutputPolicyGate(cfg *serverconfig.UtermServerConfig, guard *egress.Guard, now func() float64) hub.OutputPolicyGate {
	g := cfg.Governance
	if g.OutputPolicy == "webhook" && configured(g.OutputPolicyWebhookURL) {
		return &PolicyWebhook{webhook: governanceWebhook(*g.OutputPolicyWebhookURL, g.OutputPolicyWebhookSecret, g.OutputPolicyWebhookTimeoutS, guard, now)}
	}
	if g.OutputPolicy == "default" || g.OutputPolicy == "webhook" {
		return hub.DefaultRulesOutputPolicyGate{}
	}
	return nil
}

const maxOutputAnswers = 256

type outputAnswer struct {
	ready   chan struct{}
	expires time.Time
	rules   []hub.RedactionRule
}

// Only completed decisions may be displaced. Never queue more work than the
// gate can hold or let a cancelled reader abandon another reader's request.
func (p *PolicyWebhook) outputDecision(body []byte) *outputAnswer {
	key := sha256.Sum256(body)
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.answers == nil {
		p.answers = make(map[[32]byte]*outputAnswer)
	}
	if entry := p.answers[key]; entry != nil {
		if entry.expires.IsZero() || time.Now().Before(entry.expires) {
			return entry
		}
		delete(p.answers, key)
	}
	if len(p.answers) >= maxOutputAnswers {
		var oldest time.Time
		var victim [32]byte
		for k, entry := range p.answers {
			if !entry.expires.IsZero() && (oldest.IsZero() || entry.expires.Before(oldest)) {
				oldest, victim = entry.expires, k
			}
		}
		if oldest.IsZero() {
			return nil
		}
		delete(p.answers, victim)
	}
	entry := &outputAnswer{ready: make(chan struct{})}
	p.answers[key] = entry
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), time.Duration(p.webhook.TimeoutS*float64(time.Second)))
		defer cancel()
		rules := outputRules(p.askEncoded(ctx, body))
		p.mu.Lock()
		entry.rules, entry.expires = rules, time.Now().Add(time.Second)
		close(entry.ready)
		p.mu.Unlock()
	}()
	return entry
}

// GetRedactionRules asks for rules without sending terminal data.
func (p *PolicyWebhook) GetRedactionRules(ctx context.Context, pc hub.PolicyContext) ([]hub.RedactionRule, error) {
	body, err := questionBody(pc, map[string]any{"action": "get_redaction_rules"})
	if err != nil {
		return hub.DefaultRules(), nil
	}
	entry := p.outputDecision(body)
	if entry == nil {
		return hub.DefaultRules(), nil
	}
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case <-entry.ready:
		return slices.Clone(entry.rules), nil
	}
}

var outputPattern = regexp.MustCompile(`^(?:[a-zA-Z0-9 _:@/=-]|\\[dws.]|\[0-9\]|\[A-Za-z0-9\])+\+?$`)
var outputReplacement = regexp.MustCompile(`^[ -~]{1,64}$`)

func outputRules(answer map[string]any) []hub.RedactionRule {
	items, ok := answer["rules"].([]any)
	if !ok || len(items) > 32 {
		return hub.DefaultRules()
	}
	rules := make([]hub.RedactionRule, 0, len(items))
	for _, item := range items {
		row, _ := item.(map[string]any)
		pattern, _ := row["pattern"].(string)
		if len(pattern) > 256 || !outputPattern.MatchString(pattern) {
			return hub.DefaultRules()
		}
		replacement := "[REDACTED]"
		if value, exists := row["replacement"]; exists {
			replacement, _ = value.(string)
			if !outputReplacement.MatchString(replacement) {
				return hub.DefaultRules()
			}
		}
		rules = append(rules, hub.RedactionRule{Pattern: pattern, Replacement: replacement})
	}
	return rules
}

// governanceWebhook is an endpoint of the [governance] section. No timeout is
// two seconds, and no clock the real one.
func governanceWebhook(
	url string, secret *string, timeoutS float64, guard *egress.Guard, now func() float64,
) *serverauth.SignedWebhook {
	key := ""
	if secret != nil { // pragma: allowlist secret
		key = *secret
	}
	webhook := serverauth.NewSignedWebhook(url, key, timeoutS, guard)
	if now != nil {
		webhook.Now = now
	}
	return webhook
}

func configured(url *string) bool { return url != nil && *url != "" }

// InterceptInput implements hub.PolicyGate. The webhook is somebody else's
// machine, so secrets are taken out of what was typed.
func (p *PolicyWebhook) InterceptInput(
	ctx context.Context, data string, pc hub.PolicyContext,
) (hub.PolicyDecision, error) {
	answer := p.ask(ctx, pc, map[string]any{"action": pc.Action, "data": hub.WithoutSecrets(data)})
	if _, decides := answer["action"]; !decides && answer["allow"] == true {
		return hub.AllowDecision(), nil
	}
	return policyDecision(answer), nil
}

// InterceptFanout implements fanout.PolicyGate.
func (p *PolicyWebhook) InterceptFanout(
	ctx context.Context, command string, pc hub.PolicyContext, groupID string,
) hub.PolicyDecision {
	return policyDecision(p.ask(ctx, pc, map[string]any{"command": hub.WithoutSecrets(command), "group_id": groupID}))
}

// ask posts payload with who asks, and returns the answer, nil when there is
// none to act on.
func (p *PolicyWebhook) ask(ctx context.Context, pc hub.PolicyContext, payload map[string]any) map[string]any {
	body, err := questionBody(pc, payload)
	if err != nil {
		return nil
	}
	return p.askEncoded(ctx, body)
}

func questionBody(pc hub.PolicyContext, payload map[string]any) ([]byte, error) {
	payload["worker_id"], payload["client_id"], payload["role"] = pc.WorkerID, pc.ClientID, pc.Role
	payload["tenant_id"], payload["session_tenant_id"], payload["metadata"] = pc.TenantID, pc.SessionTenantID, pc.Metadata
	return json.Marshal(payload)
}

func (p *PolicyWebhook) askEncoded(ctx context.Context, body []byte) map[string]any {
	// A map, because encoding/json matches a struct's fields in any letter case.
	var answer map[string]any
	if !p.webhook.Ask(ctx, body, &answer) {
		return nil
	}
	return answer
}

// policyDecision reads a decision. One that cannot be read denies.
func policyDecision(answer map[string]any) hub.PolicyDecision {
	decision, _ := readDecision(answer)
	return decision
}

// readDecision reads a decision; ok=false, with one that denies, when a field
// cannot be used. Port of ext.PolicyDecision.
func readDecision(answer map[string]any) (decision hub.PolicyDecision, ok bool) {
	denied := hub.PolicyDecision{Action: "deny", TimeoutS: hub.AllowDecision().TimeoutS}
	decision = denied
	switch action := answer["action"]; action {
	case "allow", "deny", "hold":
		decision.Action = action.(string)
	default:
		return denied, false
	}
	if timeout, given := answer["timeout_s"]; given {
		seconds, ok := timeout.(float64)
		if !ok || seconds != math.Trunc(seconds) || math.Abs(seconds) > math.MaxInt32 {
			return denied, false
		}
		decision.TimeoutS = int(seconds)
	}
	var usable [2]bool
	decision.RequestID, usable[0] = optionalText(answer["request_id"])
	decision.Reason, usable[1] = optionalText(answer["reason"])
	if !usable[0] || !usable[1] {
		return denied, false
	}
	return decision, true
}

// optionalText reads a string or null; ok=false when it is neither.
func optionalText(value any) (text *string, ok bool) {
	if value == nil {
		return nil, true
	}
	given, ok := value.(string)
	return &given, ok
}
