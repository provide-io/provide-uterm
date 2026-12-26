//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http/httptest"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

func auditWebhookAt(url string, failOpen bool) *BehavioralAuditWebhook {
	cfg, secret := serverconfig.DefaultServerConfig(), policySecret // pragma: allowlist secret
	cfg.Governance.BehavioralAuditURL, cfg.Governance.BehavioralAuditSecret = &url, &secret
	cfg.Governance.BehavioralFailOpen = failOpen
	return NewBehavioralAuditWebhook(cfg, nil, hub.NewRealClock().Wall)
}

func TestNoBehavioralAuditWebhookIsConfigured(t *testing.T) {
	cfg, blank := serverconfig.DefaultServerConfig(), ""
	for _, url := range []*string{nil, &blank} {
		cfg.Governance.BehavioralAuditURL = url
		if NewBehavioralAuditWebhook(cfg, nil, nil) != nil {
			t.Errorf("%v gives a webhook", url)
		}
	}
}

// The webhook is told how a connection types and what is expected of it.
func TestBehavioralAuditWebhookSaysWhoTypesHow(t *testing.T) {
	endpoint := newPolicyEndpoint(t, `{"action":"deny","reason":"a robot"}`)
	fastest := 12.5
	decision, err := auditWebhookAt(endpoint.URL, false).AuditConnection(context.Background(),
		hub.ConnectionHeuristics{CPS: 40, Jitter: 0.25, Timestamp: 1700000000},
		hub.PolicyContext{WorkerID: "w1", ClientID: "alice", Metadata: map[string]any{"k": "v"}},
		hub.BehavioralThresholds{MaxCPS: &fastest})
	if err != nil || decision.Action != "deny" || decision.Reason == nil || *decision.Reason != "a robot" {
		t.Errorf("%+v, %v", decision, err)
	}
	asked := endpoint.signedRequests()
	if len(asked) != 1 {
		t.Fatalf("asked %q", asked)
	}
	want := map[string]any{
		"worker_id": "w1", "client_id": "alice", "metadata": map[string]any{"k": "v"},
		"tenant_id": nil, "session_tenant_id": nil,
		"heuristics": map[string]any{"cps": 40.0, "jitter": 0.25, "timestamp": 1.7e9},
		"thresholds": map[string]any{"max_cps": 12.5, "min_jitter": nil},
	}
	if body := decode(t, []byte(asked[0])); !reflect.DeepEqual(body, want) {
		t.Errorf("sent %v, want %v", body, want)
	}
}

// behavioral_fail_open is for a webhook that could not answer, or whose answer
// says nothing.
func TestBehavioralAuditWithoutAnAnswer(t *testing.T) {
	gone := httptest.NewServer(nil)
	gone.Close()
	unsayable := hub.PolicyContext{Metadata: map[string]any{"k": func() {}}}
	for name, row := range map[string]struct {
		url string
		pc  hub.PolicyContext
	}{
		"nobody there":              {url: gone.URL},
		"no URL":                    {url: "http://127.0.0.1/\x7f"},
		"a private address":         {url: "http://10.0.0.1/"},
		"an error":                  {url: newPolicyEndpoint(t, "").URL},
		"no JSON":                   {url: newPolicyEndpoint(t, "allow").URL},
		"no object":                 {url: newPolicyEndpoint(t, "null").URL},
		"no decision":               {url: newPolicyEndpoint(t, `{"allow":true}`).URL},
		"no such decision":          {url: newPolicyEndpoint(t, `{"action":"maybe"}`).URL},
		"an unusable field":         {url: newPolicyEndpoint(t, `{"action":"deny","reason":1}`).URL},
		"an unusable timeout":       {url: newPolicyEndpoint(t, `{"action":"deny","timeout_s":"soon"}`).URL},
		"what JSON has no form for": {url: newPolicyEndpoint(t, `{"action":"deny"}`).URL, pc: unsayable},
	} {
		for failOpen, want := range map[bool]string{false: "deny", true: "allow"} {
			got, err := auditWebhookAt(row.url, failOpen).AuditConnection(
				context.Background(), hub.ConnectionHeuristics{}, row.pc, hub.BehavioralThresholds{})
			if err != nil || !reflect.DeepEqual(got, hub.PolicyDecision{Action: want, TimeoutS: 60}) {
				t.Errorf("%s, fail open %v: %+v, %v", name, failOpen, got, err)
			}
		}
	}
}
