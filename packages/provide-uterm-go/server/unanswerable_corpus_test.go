//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// silentPolicy is an output policy that gives no answer once it fails.
type silentPolicy struct{ fails bool }

func (p *silentPolicy) GetRedactionRules(context.Context, hub.PolicyContext) ([]hub.RedactionRule, error) {
	if p.fails {
		return nil, errors.New("no answer")
	}
	return nil, nil
}

// TestUnanswerableRequestsCorpus replays security_requests_golden § unanswerable: why
// a session cannot be read now, though the request is in order.
func TestUnanswerableRequestsCorpus(t *testing.T) {
	var rows []struct {
		State, Method, Path string
		Body, Detail        *string
		Status              int
	}
	decodeCorpus(t, "security_requests", "unanswerable", &rows)
	if len(rows) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range rows {
		policy := &silentPolicy{}
		ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			config := hub.TermHubConfig{
				AllowWorkersWithoutToken: true, EventBus: hub.NewEventBus(hub.EventBusOptions{MaxSubscribersPerWorker: 1}),
			}
			if row.State == "policy fails" {
				config.OutputPolicyGate = policy
			}
			deps.Hub = hub.NewTermHub(config)
			deps.Webhooks = NewWebhookRegistry(WebhookOptions{Logger: quietLogger(), EventBus: deps.Hub.EventBus()})
			t.Cleanup(deps.Webhooks.(*WebhookRegistry).Shutdown)
		})
		ts.hub = ts.srv.deps.Hub
		worker := ts.setupWorker(t, "s1")
		ts.hub.CommitSnapshot("s1", worker, map[string]any{"type": "snapshot", "screen": "$ ", "ts": 1.0})
		lease := acquireLease(t, ts, "s1", adminHeaders())
		policy.fails = true
		if row.State == "watched by all" {
			if _, remove, err := ts.hub.EventBus().Watch("s1", nil, nil); err != nil {
				t.Fatal(err)
			} else {
				defer remove()
			}
		}
		body := ""
		if row.Body != nil {
			body = *row.Body
		}
		rec := ts.do(row.Method, strings.Replace(row.Path, "{lease}", lease, 1), body, adminHeaders())
		detail, _ := decode(t, rec.Body.Bytes())["detail"].(string)
		if rec.Code != row.Status || row.Detail != nil && detail != *row.Detail {
			t.Errorf("%s: %s %s is %d %s", row.State, row.Method, row.Path, rec.Code, rec.Body)
		}
		if hooks := ts.do("GET", "/api/sessions/s1/webhooks", "", adminHeaders()).Body.String(); !strings.Contains(hooks, `"webhooks":[]`) {
			t.Errorf("%s: %s left %s", row.State, row.Path, hooks)
		}
	}
}
