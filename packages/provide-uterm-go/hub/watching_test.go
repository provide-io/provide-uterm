//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"reflect"
	"strings"
	"testing"
)

// watchingBrowser is there to watch a session of a tenant that it is not of.
type watchingBrowser struct{ *fakeBrowserWS }

func (watchingBrowser) OnlyWatches() bool { return true }

func TestWhoeverOnlyWatchesReadsNoNames(t *testing.T) {
	events := []map[string]any{
		{"type": "hijack_acquired", "data": map[string]any{"owner": "alice", "lease_s": 60}},
		{"type": "approval_resolved", "data": map[string]any{"request_id": "r1"}},
		{"type": "annotation", "data": map[string]any{"principal": "alice", "label": "secret"}},
	}
	for name, want := range map[string]string{"no policy": "secret", "a policy": "[REDACTED]"} {
		h, _ := newTestHub(t, func(c *TermHubConfig) {
			if name == "a policy" {
				c.OutputPolicyGate = staticOutputGate{rules: []RedactionRule{{Pattern: "secret", Replacement: want}}}
			}
		})
		seen := []map[string]any{
			{"type": "hijack_acquired", "data": map[string]any{"lease_s": 60}},
			{"type": "annotation", "data": map[string]any{"label": want}},
		}
		watcher := watchingBrowser{newBrowserWS("w")}
		got, err := h.Router.RedactEventsForRecipient(bg(), "w1", events, watcher)
		if err != nil || !reflect.DeepEqual(got, seen) {
			t.Errorf("%s: reads %v, %v", name, got, err)
		}
		view, err := h.Router.EventView(bg(), "w1", watcher, nil)
		if err != nil || view == nil {
			t.Fatalf("%s: %v, %v", name, view, err)
		}
		shown := []map[string]any{}
		for _, event := range events {
			if event, err := view.Show(bg(), event); err != nil {
				t.Fatal(err)
			} else if event != nil {
				shown = append(shown, event)
			}
		}
		if !reflect.DeepEqual(shown, seen) {
			t.Errorf("%s: is shown %v", name, shown)
		}
	}
}

func TestWhatIsForThePeopleOfASession(t *testing.T) {
	h, _ := newTestHub(t, nil)
	registerWorkerState(h, "w1", &fakeWorkerWS{})
	insider, watcher := newBrowserWS("insider"), watchingBrowser{newBrowserWS("watcher")}
	for _, ws := range []BrowserConn{insider, watcher} {
		if _, err := h.Conn.RegisterBrowser(bg(), "w1", ws, "viewer", false); err != nil {
			t.Fatal(err)
		}
	}
	for _, kind := range []string{"presence_update", "snapshot"} {
		if err := h.Broadcast(bg(), "w1", map[string]any{"type": kind}); err != nil {
			t.Fatal(err)
		}
	}
	if got := strings.Join(insider.sent, ""); !strings.Contains(got, "presence_update") || !strings.Contains(got, "snapshot") {
		t.Errorf("an insider gets %q", got)
	}
	if got := strings.Join(watcher.sent, ""); strings.Contains(got, "presence_update") || !strings.Contains(got, "snapshot") {
		t.Errorf("whoever watches gets %q", got)
	}
}

func TestTheTenantOfASession(t *testing.T) {
	h, _ := newTestHub(t, nil)
	if got := h.SessionTenant("w1"); got != nil {
		t.Errorf("with nobody to ask it is %q", *got)
	}
	h.State.TenantOf = func(workerID string) *string { return strp("the tenant of " + workerID) }
	if got := h.SessionTenant("w1"); got == nil || *got != "the tenant of w1" {
		t.Errorf("it is %v", got)
	}
}
