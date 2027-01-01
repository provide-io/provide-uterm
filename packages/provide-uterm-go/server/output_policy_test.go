//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestOutputPolicyRequiresGate(t *testing.T) {
	ts := newTestServer(t, nil)
	deps := ts.srv.deps
	deps.Config.Governance.OutputPolicy = "default"
	if _, err := New(deps); err == nil || !strings.Contains(err.Error(), "governance.output_policy") {
		t.Fatalf("New = %v", err)
	}
}

func TestOutputPolicyCorpus(t *testing.T) {
	var cases struct {
		Sample, Default string
		Answers         []struct {
			Answer map[string]any
			Text   *string
		}
	}
	raw, err := os.ReadFile(sharedcorpus.Path(t, "output_policy.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	for i, c := range cases.Answers {
		want := cases.Default
		if c.Text != nil {
			want = *c.Text
		}
		got := hub.NewStreamRedactor(outputRules(c.Answer)).Redact(cases.Sample)
		if got != want {
			t.Errorf("case %d: got %q, want %q", i, got, want)
		}
	}
}

func TestOutputPolicyMemo(t *testing.T) {
	cfg := serverconfig.DefaultServerConfig()
	if NewOutputPolicyGate(cfg, nil, nil) != nil {
		t.Fatal("gate by default")
	}
	cfg.Governance.OutputPolicy = "default"
	if NewOutputPolicyGate(cfg, nil, nil) == nil {
		t.Fatal("missing built-in gate")
	}
	endpoint := newPolicyEndpoint(t, "")
	key := policySecret
	cfg.Governance.OutputPolicy = "webhook"
	cfg.Governance.OutputPolicyWebhookURL = &endpoint.URL
	cfg.Governance.OutputPolicyWebhookSecret = &key
	p := NewOutputPolicyGate(cfg, nil, nil).(*PolicyWebhook)
	pc := hub.PolicyContext{WorkerID: "one"}
	get := func(reader hub.PolicyContext) []hub.RedactionRule {
		rules, err := p.GetRedactionRules(t.Context(), reader)
		if err != nil {
			t.Fatal(err)
		}
		return rules
	}
	get(pc)[0].Pattern = "changed"
	if get(pc)[0].Pattern == "changed" || len(endpoint.signedRequests()) != 1 {
		t.Fatal("fallback was not isolated and reused")
	}
	endpoint.say("{\"rules\":[]}")
	pc.Metadata = map[string]any{"tenant": "b"}
	if len(get(pc)) != 0 || len(endpoint.signedRequests()) != 2 {
		t.Fatal("reused other metadata")
	}
	if len(get(hub.PolicyContext{Metadata: map[string]any{"invalid": make(chan int)}})) == 0 {
		t.Fatal("invalid question")
	}
	p.mu.Lock()
	for _, entry := range p.answers {
		entry.expires = time.Now().Add(-time.Second)
	}
	p.mu.Unlock()
	if len(get(pc)) != 0 || len(endpoint.signedRequests()) != 3 {
		t.Fatal("expired answer reused")
	}
	body, err := questionBody(pc, map[string]any{"action": "get_redaction_rules"})
	if err != nil {
		t.Fatal(err)
	}
	pending := &outputAnswer{ready: make(chan struct{})}
	p.answers = map[[32]byte]*outputAnswer{sha256.Sum256(body): pending}
	if p.outputDecision(body) != pending {
		t.Fatal("in-flight question was asked twice")
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := p.GetRedactionRules(ctx, pc); err != context.Canceled {
		t.Fatal("waiter cancellation")
	}
	for i := 0; i < maxOutputAnswers-1; i++ {
		p.answers[[32]byte{byte(i)}] = pending
	}
	if len(get(hub.PolicyContext{})) == 0 {
		t.Fatal("overload should use defaults")
	}
	p.answers[[32]byte{}] = &outputAnswer{expires: time.Now()}
	if len(get(hub.PolicyContext{})) != 0 || len(p.answers) != maxOutputAnswers {
		t.Fatal("evict one completed entry")
	}
}
