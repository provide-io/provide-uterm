//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package tunnelclient

import (
	"context"
	"encoding/base64"
	"fmt"
	"slices"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// decided is a decision as intercept_golden writes it.
func decided(d InterceptDecision) map[string]any {
	out := map[string]any{"action": d.Action, "headers": nil, "body": nil}
	if d.Headers != nil {
		out["headers"] = d.Headers
	}
	if d.Body != nil {
		out["body"] = base64.StdEncoding.EncodeToString(d.Body)
	}
	return out
}

// TestInterceptCorpus replays intercept_golden: what a browser may do with a request that
// waits for it, and how the waiting ends.
func TestInterceptCorpus(t *testing.T) {
	var corpus struct {
		Denylist []string
		Parsed   []struct {
			Name              string
			Message, Decision map[string]any
		}
		Gates []struct {
			Name  string
			Given struct {
				TimeoutS      float64 `json:"timeout_s"`
				TimeoutAction string  `json:"timeout_action"`
			}
			Enabled        bool
			InspectEnabled bool    `json:"inspect_enabled"`
			TimeoutS       float64 `json:"timeout_s"`
			TimeoutAction  string  `json:"timeout_action"`
			PendingCount   int     `json:"pending_count"`
		}
		Flows []struct {
			Name     string
			Waiting  int `json:"pending_while_waiting"`
			Resolved bool
			Decision map[string]any
			After    int `json:"pending_after"`
		}
	}
	sharedcorpus.Read(t, "intercept", &corpus)
	if len(corpus.Parsed) == 0 || len(corpus.Gates) == 0 || len(corpus.Flows) == 0 {
		t.Fatal("no rows")
	}
	refused := make([]string, 0, len(denylistedHeaders))
	for name := range denylistedHeaders {
		refused = append(refused, name)
	}
	slices.Sort(refused)
	sharedcorpus.Same(t, "the headers nobody may set", refused, corpus.Denylist)
	for _, row := range corpus.Parsed {
		sharedcorpus.Same(t, row.Name, decided(ParseActionMessage(row.Message)), row.Decision)
	}
	for _, row := range corpus.Gates {
		gate := NewInterceptGate(row.Given.TimeoutS, row.Given.TimeoutAction)
		if gate.Enabled() != row.Enabled || gate.InspectEnabled() != row.InspectEnabled || gate.TimeoutS() != row.TimeoutS ||
			gate.TimeoutAction() != row.TimeoutAction || gate.PendingCount() != row.PendingCount {
			t.Errorf("%s: %+v", row.Name, gate)
		}
	}

	drop := ParseActionMessage(map[string]any{"action": "drop"})
	acts := map[string]func(*InterceptGate) bool{
		"a decision arriving":               func(g *InterceptGate) bool { return g.Resolve("r0", drop) },
		"a decision nobody was waiting for": func(g *InterceptGate) bool { return g.Resolve("r-unknown", drop) },
		"a second decision for the same request": func(g *InterceptGate) bool {
			return g.Resolve("r0", drop) && !g.Resolve("r0", ParseActionMessage(map[string]any{"action": "forward"}))
		},
		"nothing arriving before the timeout": func(*InterceptGate) bool { return false },
		"everything released at once":         func(g *InterceptGate) bool { return g.CancelAll("drop") == 3 },
		"releasing nothing":                   func(g *InterceptGate) bool { return g.CancelAll("forward") == 0 },
	}
	for _, row := range corpus.Flows {
		act, known := acts[row.Name]
		if !known {
			t.Errorf("%s: a new row", row.Name)
			continue
		}
		gate := NewInterceptGate(1, "drop")
		answers := make(chan InterceptDecision, row.Waiting)
		for i := range row.Waiting {
			go func() { answers <- gate.AwaitDecision(context.Background(), fmt.Sprintf("r%d", i)) }()
		}
		for gate.PendingCount() < row.Waiting {
			time.Sleep(time.Millisecond)
		}
		if got := act(gate); got != row.Resolved {
			t.Errorf("%s: resolved %t", row.Name, got)
		}
		for range row.Waiting {
			sharedcorpus.Same(t, row.Name, decided(<-answers), row.Decision)
		}
		if gate.PendingCount() != row.After {
			t.Errorf("%s: %d wait still", row.Name, gate.PendingCount())
		}
	}
}
