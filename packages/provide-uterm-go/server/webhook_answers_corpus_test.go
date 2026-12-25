//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// answeredBy asks each webhook of webhookanswers § answer_limit and reports
// whether it took the answer.
var answeredBy = map[string]func(url string) bool{
	// Like the owner hook, one that has to sign and to repeat the nonce.
	"identity_provider": func(url string) bool {
		idp, _ := serverauth.NewWebhookIdentityProvider(url, serverauth.WebhookIDPOptions{Secret: ownerHookKey})
		principal, _ := idp.Authenticate(context.Background(), &serverauth.Request{})
		return principal != nil
	},
	"authorization": func(url string) bool {
		viewer := &serverauth.Principal{SubjectID: "alice", Roles: serverauth.NewSet("viewer")}
		return serverauth.NewWebhookAuthorizationProvider(url, "", 2, nil).IsAdmin(viewer)
	},
	"input_policy": func(url string) bool {
		decision, _ := policyWebhookAt(url, "", nil).InterceptInput(context.Background(), "ls", hub.PolicyContext{})
		return decision.Action == "allow"
	},
	"fanout_policy": func(url string) bool {
		return policyWebhookAt(url, "", nil).InterceptFanout(context.Background(), "ls", hub.PolicyContext{}, "g").Action == "allow"
	},
	"behavioral_audit": func(url string) bool {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.BehavioralAuditURL = &url
		decision, _ := NewBehavioralAuditWebhook(cfg, nil, nil).AuditConnection(
			context.Background(), hub.ConnectionHeuristics{}, hub.PolicyContext{}, hub.BehavioralThresholds{})
		return decision.Action == "allow"
	},
	"recording": func(url string) bool {
		meta, _ := NewWebhookRecordingStore(url, "", 2*time.Second, NewEgressGuard(nil, nil)).RecordingMeta("s1")
		return meta.Exists
	},
	"pam_owner_hook": func(url string) bool {
		pi := NewPamIntegration(ownerHookAt(url), newFakeRegistry(), nil, quietLogger())
		decided, err := pi.askOwner(context.Background(), pty.PamEvent{Username: "u"}, "s1", false)
		return err == nil && decided["owner"] == "alice"
	},
	"pam_relay_tunnel": func(url string) bool {
		token := "t"
		cfg := serverconfig.PamConfig{RelayURL: &url, RelayToken: &token}
		workerToken, _, err := NewPamIntegration(cfg, newFakeRegistry(), nil, quietLogger()).
			createRelayTunnel(context.Background(), "s1", "d")
		return err == nil && workerToken == "t"
	},
	"session_webhook": func(url string) bool {
		m := NewWebhookRegistry(WebhookOptions{Logger: quietLogger()})
		return m.attempt(&webhookEntry{url: url}, thisMachine, nil, http.Header{}, 0)
	},
}

var thisMachine = egress.Route{Addresses: []string{"127.0.0.1"}}

// TestAnswerLimitCorpus: of no webhook is more read than may be, and what a
// webhook said is taken whole or not at all.
func TestAnswerLimitCorpus(t *testing.T) {
	var rows []struct {
		Webhook, Body string
		PaddedTo      int `json:"padded_to"`
		Taken         bool
	}
	decodeCorpus(t, "webhookanswers", "answer_limit", &rows)
	for _, row := range rows {
		if row.Webhook == "output_policy" {
			continue // a gate that no setting gives a server
		}
		ask := answeredBy[row.Webhook]
		if ask == nil {
			t.Fatalf("nobody asks the webhook %q", row.Webhook)
		}
		hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			var asked struct{ Nonce string }
			raw, _ := io.ReadAll(r.Body)
			_ = json.Unmarshal(raw, &asked)
			body := strings.Replace(row.Body, `"nonce":"n"`, `"nonce":"`+asked.Nonce+`"`, 1)
			if row.Webhook == "identity_provider" {
				body = `{"nonce":"` + asked.Nonce + `",` + body[1:]
			}
			body += strings.Repeat(" ", max(0, row.PaddedTo-len(body)))
			stamp := r.Header.Get("X-Uterm-Timestamp")
			w.Header().Set("X-Uterm-Timestamp", stamp)
			w.Header().Set("X-Uterm-Signature", serverauth.BuildWebhookSignature(ownerHookKey, []byte(body), stamp))
			_, _ = w.Write([]byte(body))
		}))
		if taken := ask(hook.URL); taken != row.Taken {
			t.Errorf("%s of %d bytes: taken = %v", row.Webhook, row.PaddedTo, taken)
		}
		hook.Close()
	}
}
