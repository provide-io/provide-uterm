//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"testing"
)

// roleRules is an output policy that maps a role to its rules, or fails.
type roleRules struct {
	rules map[string][]RedactionRule
	err   error
}

func (g roleRules) GetRedactionRules(_ context.Context, pc PolicyContext) ([]RedactionRule, error) {
	return g.rules[*pc.Role], g.err
}

// TestStartupWindowCorpus replays security_output_golden.json: a screen held for
// a browser that is starting up goes through the output policy for that
// browser's role, exactly as a live one does.
func TestStartupWindowCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_output_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name      string
			Role      string
			Policy    map[string][]RedactionRule
			Broadcast []map[string]any
			Released  []map[string]any
		} `json:"startup_window"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("empty corpus")
	}
	for _, row := range corpus.Rows {
		h, _ := newTestHub(t, func(cfg *TermHubConfig) {
			if row.Policy != nil {
				cfg.OutputPolicyGate = roleRules{rules: row.Policy}
			}
		})
		ws := newBrowserWS("b")
		_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, row.Role, true)
		for _, frame := range row.Broadcast {
			_ = h.Router.Broadcast(bg(), "w1", frame)
		}
		if ws.count() != 0 {
			t.Errorf("%s: written to while starting up", row.Name)
		}
		_ = h.Conn.ActivateBrowserBroadcasts(bg(), "w1", ws)
		var released []map[string]any
		for _, payload := range ws.payloads() {
			text, _ := json.Marshal(decodeOneControl(t, payload))
			var frame map[string]any
			_ = json.Unmarshal(text, &frame)
			released = append(released, frame)
		}
		if !reflect.DeepEqual(released, row.Released) {
			t.Errorf("%s:\n  go:     %v\n  python: %v", row.Name, released, row.Released)
		}
	}
}

// A policy that fails must not let the screen out as it stands, and the caller
// has to hear of it so it can end the connection.
func TestStartupScreenIsNotSentWhenThePolicyFails(t *testing.T) {
	down := errors.New("policy down")
	h, _ := newTestHub(t, func(cfg *TermHubConfig) {
		cfg.OutputPolicyGate = roleRules{err: down}
	})
	ws := newBrowserWS("b")
	_, _ = h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", true)
	_ = h.Router.Broadcast(bg(), "w1", map[string]any{"type": "snapshot", "screen": "SECRET-1", "ts": 1.0})
	if err := h.ActivateBrowserBroadcasts(bg(), "w1", ws); !errors.Is(err, down) {
		t.Errorf("activation = %v, want the policy's error", err)
	}
	if got := ws.payloads(); len(got) != 0 {
		t.Errorf("sent %q", got)
	}
	// Still starting up, so nothing later is sent to it either.
	_ = h.Router.Broadcast(bg(), "w1", map[string]any{"type": "snapshot", "screen": "SECRET-2", "ts": 2.0})
	if got := ws.payloads(); len(got) != 0 {
		t.Errorf("sent %q after the failure", got)
	}
}

// TestStartupStatesCorpus replays security_output_golden § startup_states: what a
// browser learns when it is let in of what changed since it was registered.
func TestStartupStatesCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_output_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name     string
			Steps    []string
			Released []map[string]any
		} `json:"startup_states"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		h, _ := newTestHub(t, nil)
		if _, err := h.RegisterWorker(bg(), "w1", &fakeWorkerWS{}); err != nil {
			t.Fatal(err)
		}
		driver, late := newBrowserWS("driver"), newBrowserWS("late")
		_, _ = h.Conn.RegisterBrowser(bg(), "w1", driver, "admin", false)
		_, _ = h.Conn.RegisterBrowser(bg(), "w1", late, "viewer", true)
		for _, step := range row.Steps {
			switch step {
			case "hijack":
				_, _ = h.TryAcquireWsHijack(bg(), "w1", driver)
				_ = h.BroadcastHijackState(bg(), "w1")
			case "release":
				_, _ = h.TryReleaseWsHijack(bg(), "w1", driver)
				_ = h.BroadcastHijackState(bg(), "w1")
			case "open":
				_, _, _ = h.SetInputMode(bg(), "w1", "open")
			case "hijack mode":
				_, _, _ = h.SetInputMode(bg(), "w1", "hijack")
			default:
				_ = h.Router.Broadcast(bg(), "w1", map[string]any{"type": step})
			}
		}
		if late.count() != 0 {
			t.Errorf("%s: written to while starting up", row.Name)
		}
		_ = h.Conn.ActivateBrowserBroadcasts(bg(), "w1", late)
		released := []map[string]any{}
		for _, payload := range late.payloads() {
			text, _ := json.Marshal(decodeOneControl(t, payload))
			var frame map[string]any
			_ = json.Unmarshal(text, &frame)
			delete(frame, "ts")
			if frame["type"] == "hijack_state" { // which leaves out what is null; see frames
				for _, name := range []string{"owner", "lease_expires_at"} {
					if _, given := frame[name]; !given {
						frame[name] = nil
					}
				}
				if frame["lease_expires_at"] != nil {
					frame["lease_expires_at"] = "a time"
				}
			}
			released = append(released, frame)
		}
		if !reflect.DeepEqual(released, row.Released) {
			t.Errorf("%s:\n  go:     %v\n  python: %v", row.Name, released, row.Released)
		}
	}
}
