//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

const policySecret = "policy-webhook-secret" // pragma: allowlist secret

// policyEndpoint is an operator's policy webhook. It gives answer under a good
// signature, or a 503 when answer is empty, and keeps the bodies it was asked
// under one.
type policyEndpoint struct {
	*httptest.Server
	mu     sync.Mutex
	answer string
	asked  []string
}

func newPolicyEndpoint(t *testing.T, answer string) *policyEndpoint {
	t.Helper()
	p := &policyEndpoint{answer: answer}
	p.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		now := float64(time.Now().UnixNano()) / 1e9
		p.mu.Lock()
		defer p.mu.Unlock()
		if serverauth.VerifyWebhookSignature(policySecret, body, r.Header.Get("X-Uterm-Signature"),
			r.Header.Get("X-Uterm-Timestamp"), serverauth.DefaultMaxAgeS, &now) {
			p.asked = append(p.asked, string(body))
		}
		if p.answer == "" {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		ts := strconv.FormatFloat(now, 'f', -1, 64)
		w.Header().Set("X-Uterm-Timestamp", ts)
		w.Header().Set("X-Uterm-Signature", serverauth.BuildWebhookSignature(policySecret, []byte(p.answer), ts))
		_, _ = io.WriteString(w, p.answer)
	}))
	t.Cleanup(p.Close)
	return p
}

func (p *policyEndpoint) say(answer string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.answer = answer
}

func (p *policyEndpoint) signedRequests() []string {
	p.mu.Lock()
	defer p.mu.Unlock()
	return append([]string(nil), p.asked...)
}

// governedBy configures a server to ask p, through the hub it is given.
func governedBy(p *policyEndpoint, opt func(*serverconfig.UtermServerConfig, *Deps)) func(*serverconfig.UtermServerConfig, *Deps) {
	return func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		url, secret := p.URL, policySecret // pragma: allowlist secret
		cfg.Governance.PolicyWebhookURL, cfg.Governance.PolicyWebhookSecret = &url, &secret
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			PolicyGate: NewPolicyWebhook(cfg, nil, deps.Clock.Wall), Clock: deps.Clock,
			EventBus: hub.NewEventBus(hub.EventBusOptions{}), OnMetric: deps.Metrics.Inc, Logger: deps.Logger,
		})
		if opt != nil {
			opt(cfg, deps)
		}
	}
}

func policyWebhookAt(url, secret string, now func() float64) *PolicyWebhook {
	cfg := serverconfig.DefaultServerConfig()
	cfg.Governance.PolicyWebhookURL, cfg.Governance.PolicyWebhookSecret = &url, &secret
	return NewPolicyWebhook(cfg, nil, now)
}

// TestGovernanceAnswersCorpus: an answer counts only under a signature that
// verifies (security_identity § governance_answers). The output column
// is a gate that no setting gives a server.
func TestGovernanceAnswersCorpus(t *testing.T) {
	var section struct {
		Now   float64
		Cases []struct {
			Name, Body string
			Secret     *string
			Status     int
			Headers    map[string]string
			Outcome    struct {
				Input, Fanout, Behavioral string
				FailOpen                  string `json:"behavioral_fail_open"`
			}
		}
	}
	decodeCorpus(t, "security_identity", "governance_answers", &section)
	if len(section.Cases) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range section.Cases {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			for name, value := range row.Headers {
				w.Header().Set(name, value)
			}
			w.WriteHeader(row.Status)
			_, _ = io.WriteString(w, row.Body)
		}))
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.PolicyWebhookURL, cfg.Governance.PolicyWebhookSecret = &srv.URL, row.Secret
		cfg.Governance.BehavioralAuditURL, cfg.Governance.BehavioralAuditSecret = &srv.URL, row.Secret
		gate := NewPolicyWebhook(cfg, nil, func() float64 { return section.Now })
		input, err := gate.InterceptInput(context.Background(), "ls\n", hub.PolicyContext{})
		fanout := gate.InterceptFanout(context.Background(), "ls\n", hub.PolicyContext{}, "g1")
		var audits [2]string
		for i, failOpen := range []bool{false, true} {
			cfg.Governance.BehavioralFailOpen = failOpen
			audit := NewBehavioralAuditWebhook(cfg, nil, func() float64 { return section.Now })
			decision, _ := audit.AuditConnection(context.Background(), hub.ConnectionHeuristics{}, hub.PolicyContext{}, hub.BehavioralThresholds{})
			audits[i] = decision.Action
		}
		srv.Close()
		if audits != [2]string{row.Outcome.Behavioral, row.Outcome.FailOpen} {
			t.Errorf("%s: the audit answers %q", row.Name, audits)
		}
		if err != nil || input.Action != row.Outcome.Input || fanout.Action != row.Outcome.Fanout {
			t.Errorf("%s: input %q, fanout %q, %v", row.Name, input.Action, fanout.Action, err)
		}
	}
}

func TestPolicyWebhookReadsADecision(t *testing.T) {
	why, id := "why", "r1"
	deny := hub.PolicyDecision{Action: "deny", TimeoutS: 60}
	allow := hub.AllowDecision()
	endpoint := newPolicyEndpoint(t, "")
	gate := policyWebhookAt(endpoint.URL, policySecret, hub.NewRealClock().Wall)
	for _, row := range []struct {
		answer        string
		input, fanout hub.PolicyDecision
	}{
		{`{"action":"allow"}`, allow, allow},
		{`{"action":"hold","timeout_s":5,"request_id":"r1","reason":"why","more":1}`,
			hub.PolicyDecision{Action: "hold", TimeoutS: 5, RequestID: &id, Reason: &why},
			hub.PolicyDecision{Action: "hold", TimeoutS: 5, RequestID: &id, Reason: &why}},
		{`{"action":"deny","reason":"why"}`,
			hub.PolicyDecision{Action: "deny", TimeoutS: 60, Reason: &why},
			hub.PolicyDecision{Action: "deny", TimeoutS: 60, Reason: &why}},
		// The short form is for input alone.
		{`{"allow":true}`, allow, deny},
		{`{"allow":"true"}`, deny, deny},
		{`{"ALLOW":true}`, deny, deny},
		{`{"ACTION":"allow"}`, deny, deny},
		{`{"allow":true,"action":"maybe"}`, deny, deny},
		{`{"action":null,"allow":true}`, deny, deny},
		// A field that cannot be used spoils the answer.
		{`{"action":"allow","timeout_s":"soon"}`, deny, deny},
		{`{"action":"allow","timeout_s":1.5}`, deny, deny},
		{`{"action":"allow","timeout_s":1e300}`, deny, deny},
		{`{"action":"allow","request_id":1}`, deny, deny},
		{`{"action":"allow","reason":[]}`, deny, deny},
		{`["allow"]`, deny, deny},
		{`allow`, deny, deny},
		{``, deny, deny},
	} {
		endpoint.say(row.answer)
		input, err := gate.InterceptInput(context.Background(), "ls\n", hub.PolicyContext{})
		if err != nil || !reflect.DeepEqual(input, row.input) {
			t.Errorf("%s: input %+v, %v", row.answer, input, err)
		}
		if got := gate.InterceptFanout(context.Background(), "ls\n", hub.PolicyContext{}, "g1"); !reflect.DeepEqual(got, row.fanout) {
			t.Errorf("%s: fanout %+v", row.answer, got)
		}
	}
}

func TestPolicyWebhookSaysWhoTypesWhat(t *testing.T) {
	endpoint := newPolicyEndpoint(t, `{"action":"allow"}`)
	gate := policyWebhookAt(endpoint.URL, policySecret, hub.NewRealClock().Wall)
	role, action := "admin", "input"
	typed := "export AWS_KEY=AKIAABCDEFGHIJKLMNOP\n" // pragma: allowlist secret
	pc := hub.PolicyContext{
		WorkerID: "w1", ClientID: "alice", Role: &role, Action: &action, Metadata: map[string]any{"k": "v"},
		TenantID: new("acme"), SessionTenantID: new("globex"),
	}
	_, _ = gate.InterceptInput(context.Background(), typed, pc)
	_ = gate.InterceptFanout(context.Background(), typed, pc, "g1")
	asked := endpoint.signedRequests()
	if len(asked) != 2 {
		t.Fatalf("asked %q", asked)
	}
	who := map[string]any{
		"worker_id": "w1", "client_id": "alice", "role": "admin", "metadata": map[string]any{"k": "v"},
		"tenant_id": "acme", "session_tenant_id": "globex",
	}
	for i, own := range []map[string]any{{"action": "input"}, {"group_id": "g1"}} {
		body := decode(t, []byte(asked[i]))
		text, _ := body[[]string{"data", "command"}[i]].(string)
		if strings.Contains(asked[i], "AKIAABCDEFGHIJKLMNOP") || !strings.HasPrefix(text, "export AWS_KEY=") {
			t.Errorf("sent %q", text)
		}
		delete(body, "data")
		delete(body, "command")
		for key, value := range who {
			own[key] = value
		}
		if !reflect.DeepEqual(body, own) {
			t.Errorf("sent %v, want %v", body, own)
		}
	}
}

func TestPolicyWebhookThatCannotBeAskedDenies(t *testing.T) {
	endpoint := newPolicyEndpoint(t, `{"action":"allow"}`)
	elsewhere := httptest.NewServer(http.RedirectHandler(endpoint.URL, http.StatusTemporaryRedirect))
	defer elsewhere.Close()
	gone := httptest.NewServer(nil)
	gone.Close()
	for name, url := range map[string]string{
		"a redirect": elsewhere.URL, "nobody there": gone.URL, "a private address": "http://10.0.0.1/",
	} {
		gate := policyWebhookAt(url, policySecret, hub.NewRealClock().Wall)
		if got, err := gate.InterceptInput(context.Background(), "ls\n", hub.PolicyContext{}); err != nil || got.Action != "deny" {
			t.Errorf("%s: %+v, %v", name, got, err)
		}
	}
	gate := policyWebhookAt(endpoint.URL, policySecret, hub.NewRealClock().Wall)
	unsayable := hub.PolicyContext{Metadata: map[string]any{"k": func() {}}}
	if got := gate.InterceptFanout(context.Background(), "ls\n", unsayable, "g1"); got.Action != "deny" {
		t.Errorf("a context JSON has no form for: %+v", got)
	}
	if asked := endpoint.signedRequests(); len(asked) != 0 {
		t.Errorf("asked %q", asked)
	}
}

func TestNoPolicyWebhookIsNoGate(t *testing.T) {
	empty := ""
	for _, url := range []*string{nil, &empty} {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.PolicyWebhookURL = url
		if gate := NewPolicyWebhook(cfg, nil, nil); gate != nil {
			t.Errorf("%v", gate)
		}
	}
}

// A server whose hub does not ask the webhook it is configured with would let
// everything through.
func TestNewRefusesAPolicyWebhookNobodyAsks(t *testing.T) {
	ts := newTestServer(t, nil)
	deps := ts.srv.deps
	url := newPolicyEndpoint(t, "").URL
	deps.Config.Governance.PolicyWebhookURL = &url
	if _, err := New(deps); err == nil || !strings.Contains(err.Error(), "governance.policy_webhook_url") {
		t.Fatalf("New = %v", err)
	}
}

// TestPolicyWebhookJudgesARESTLease: keys sent under a lease are asked about too.
func TestPolicyWebhookJudgesARESTLease(t *testing.T) {
	endpoint := newPolicyEndpoint(t, "")
	ts := newTestServer(t, governedBy(endpoint, nil))
	worker := ts.setupWorker(t, "w1")
	lease := acquireLease(t, ts, "w1", as("alice", "admin"))
	for _, answer := range []string{"", `{"action":"deny"}`} {
		endpoint.say(answer)
		if rec := sendKeys(t, ts, lease, "ls\n"); rec.Code != http.StatusForbidden || worker.typed(t) != "" {
			t.Errorf("%q: %d %s, typed %q", answer, rec.Code, rec.Body, worker.typed(t))
		}
	}
	endpoint.say(`{"action":"allow"}`)
	if rec := sendKeys(t, ts, lease, "ls\n"); rec.Code != http.StatusOK || worker.typed(t) != "ls\n" {
		t.Errorf("%d %s, typed %q", rec.Code, rec.Body, worker.typed(t))
	}
	if asked := endpoint.signedRequests(); len(asked) != 3 {
		t.Errorf("asked %q", asked)
	}
}
