//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"
)

// wordGate decides by what a command starts with, as a policy would.
type wordGate struct{ asked []string }

func (g *wordGate) InterceptInput(_ context.Context, command string, _ PolicyContext) (PolicyDecision, error) {
	g.asked = append(g.asked, command)
	switch {
	case strings.HasPrefix(command, "rm"):
		return PolicyDecision{Action: "hold", TimeoutS: 60}, nil
	case strings.HasPrefix(command, "halt"):
		return PolicyDecision{Action: "deny"}, nil
	case strings.HasPrefix(command, "again"):
		return PolicyDecision{Action: "hold", TimeoutS: 60, RequestID: strp("first")}, nil
	case strings.HasPrefix(command, "fail"):
		return PolicyDecision{}, errors.New("policy down")
	}
	return PolicyDecision{Action: "allow"}, nil
}

// approveWithTyped holds "first" for approval, types more while waiting, and
// approves.
func approveWithTyped(t *testing.T, typed ...string) (*TermHub, *wordGate, *fakeBrowserWS, []string) {
	t.Helper()
	gate := &wordGate{}
	h, _ := newTestHub(t, func(c *TermHubConfig) { c.PolicyGate, c.MaxInputChars, c.MaxBufferChars = gate, 100, 1000 })
	worker := &fakeWorkerWS{}
	registerWorkerState(h, "w", worker)
	b := newBrowserWS("b1")
	registerActiveBrowser(t, h, "w", b, "admin")
	reqID, err := h.ParkBrowserForApproval(bg(), "w", b, "first\n", PolicyDecision{Action: "hold", TimeoutS: 60, RequestID: strp("first")})
	if err != nil {
		t.Fatal(err)
	}
	for _, data := range typed {
		h.TryHoldBrowserInput(b, data)
	}
	if resolved, err := h.ResolveApproval(bg(), reqID, true, nil, nil); !resolved || err != nil {
		t.Fatalf("resolve = %v, %v", resolved, err)
	}
	if status := h.Approvals.Get(reqID).Status; status != ApprovalApproved {
		t.Errorf("status %q", status)
	}
	var sent []string
	for _, payload := range worker.payloads() {
		sent = append(sent, decodeTerminalData(t, payload))
	}
	return h, gate, b, sent
}

func errorsTold(t *testing.T, b *fakeBrowserWS) []any {
	t.Helper()
	var told []any
	for _, payload := range b.payloads() {
		if strings.HasPrefix(payload, controlPrefix) {
			if frame := decodeOneControl(t, payload); frame["type"] == "error" {
				told = append(told, frame["message"])
			}
		}
	}
	return told
}

// Approving one command approves that command. What was typed while waiting for
// it goes through the policy like anything else.
func TestTypedWhileParkedGoesThroughThePolicy(t *testing.T) {
	for _, c := range []struct {
		name   string
		typed  []string
		asked  []string
		sent   []string
		parked bool
		told   []any
	}{
		{"nothing", nil, nil, []string{"first\n"}, false, nil},
		{"allowed", []string{"l", "s\n"}, []string{"ls\n"}, []string{"first\n", "ls\n"}, false, nil},
		{"no complete line", []string{"l"}, []string{"l"}, []string{"first\n"}, false, nil},
		{"two commands", []string{"ls; pwd\n"}, []string{"ls", "pwd"}, []string{"first\n", "ls; pwd\n"}, false, nil},
		{"one of two denied", []string{"ls && halt now\n"}, []string{"ls", "halt now"}, []string{"first\n"}, false,
			[]any{"Command part blocked by policy: halt now"}},
		{"denied before the line is complete", []string{"halt"}, []string{"halt"}, []string{"first\n"}, false,
			[]any{"Command part blocked by policy: halt"}},
		{"denied", []string{"halt\n"}, []string{"halt\n"}, []string{"first\n"}, false, []any{"Command part blocked by policy: halt\n"}},
		{"held in its turn", []string{"rm -rf /\n"}, []string{"rm -rf /\n"}, []string{"first\n"}, true, nil},
		{"held under an id that is taken", []string{"again\n"}, []string{"again\n"}, []string{"first\n"}, false, nil},
		{"the policy fails", []string{"fail\n"}, []string{"fail\n"}, []string{"first\n"}, false, nil},
		{"longer than one input may be", []string{strings.Repeat("x", 101)}, nil, []string{"first\n"}, false, []any{"Input too long."}},
	} {
		h, gate, b, sent := approveWithTyped(t, c.typed...)
		if !reflect.DeepEqual(gate.asked, c.asked) {
			t.Errorf("%s: the policy was asked %q, want %q", c.name, gate.asked, c.asked)
		}
		if !reflect.DeepEqual(sent, c.sent) {
			t.Errorf("%s: the worker got %q, want %q", c.name, sent, c.sent)
		}
		if got := h.IsBrowserParked(b); got != c.parked {
			t.Errorf("%s: parked = %v", c.name, got)
		}
		pending := h.Approvals.PendingApprovals()
		if (len(pending) == 1) != c.parked || (c.parked && pending[0].Command != c.typed[0]) {
			t.Errorf("%s: pending %v", c.name, pending)
		}
		if told := errorsTold(t, b); !reflect.DeepEqual(told, c.told) {
			t.Errorf("%s: the browser was told %v, want %v", c.name, told, c.told)
		}
	}
}
