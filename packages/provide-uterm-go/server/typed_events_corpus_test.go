//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http"
	"testing"
)

// TestTypedEventsCorpus replays security_identity § typed_events: the events that
// say what was typed, in a browser or under a lease, have none of its secrets, nor
// a part of one that was cut off.
func TestTypedEventsCorpus(t *testing.T) {
	var rows []struct {
		Keys       string
		InputSend  string `json:"input_send"`
		HijackSend string `json:"hijack_send"`
	}
	decodeCorpus(t, "security_identity", "typed_events", &rows)
	for _, row := range rows {
		ts := newTestServer(t, nil)
		ts.setupWorker(t, "w1")
		ts.hub.RecordBrowserInput(context.Background(), "w1", row.Keys)
		lease := acquireLease(t, ts, "w1", as("alice", "admin"))
		if rec := sendKeys(t, ts, lease, row.Keys); rec.Code != http.StatusOK {
			t.Fatalf("send: %d %s", rec.Code, rec.Body.String())
		}
		got := map[any]any{}
		for _, event := range ts.hub.GetRecentEvents(context.Background(), "w1", 10) {
			if data, ok := event["data"].(map[string]any); ok {
				got[event["type"]] = data["keys"]
			}
		}
		if got["input_send"] != row.InputSend || got["hijack_send"] != row.HijackSend {
			t.Errorf("%q: %q and %q", row.Keys, got["input_send"], got["hijack_send"])
		}
	}
}
