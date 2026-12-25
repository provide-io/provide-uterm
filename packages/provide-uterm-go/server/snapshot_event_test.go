//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// Whichever socket a worker sends its screen on, the screen is an event of the
// session, whole and with its number, and the current screen has the same number.
func TestEveryScreenIsAnEvent(t *testing.T) {
	screen := map[string]any{
		"type": "snapshot", "screen": "login:", "screen_hash": "h1", "cols": 80.0, "ts": 5.0,
		"prompt_detected": map[string]any{"prompt_id": "login"},
	}
	control, err := controlchannel.EncodeControlFrame(screen)
	if err != nil {
		t.Fatal(err)
	}
	tunnel, err := tunnelclient.EncodeControl(screen)
	if err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		path  string
		kind  websocket.MessageType
		frame []byte
	}{
		{"/ws/worker/w1/term", websocket.MessageText, []byte(control)},
		{"/tunnel/w1", websocket.MessageBinary, tunnel},
	} {
		ts := newTestServer(t, nil)
		ts.srv.MarkReady()
		ts.reg.add("w1", "admin1", "public")
		listener := httptest.NewServer(ts.srv.Handler())
		defer listener.Close()
		ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
		defer cancel()
		worker, _, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(listener.URL, "http")+c.path, nil)
		if err != nil {
			t.Fatal(err)
		}
		defer func() { _ = worker.CloseNow() }()
		if err := worker.Write(ctx, c.kind, c.frame); err != nil {
			t.Fatal(err)
		}
		var current map[string]any
		waitUntil(t, 5*time.Second, func() bool {
			current, _ = ts.hub.GetLastSnapshot(ctx, "w1", nil)
			return current != nil
		})
		var events []readEvent
		waitUntil(t, 5*time.Second, func() bool {
			answer := ts.do("GET", "/api/sessions/w1/events", "", adminHeaders())
			return json.Unmarshal(answer.Body.Bytes(), &events) == nil && len(events) > 0
		})
		want := map[string]any{
			"prompt_id": "login", "event_seq": 1.0,
			// What the worker did not say.
			"cursor": map[string]any{"x": 0.0, "y": 0.0}, "rows": 25.0, "cursor_at_end": true, "has_trailing_space": false,
			"raw_tail": nil, "chunks_read": nil, "bytes_read": nil,
		}
		for name, value := range screen {
			want[name] = value
		}
		if len(events) != 1 || events[0].Type != "snapshot" || !reflect.DeepEqual(events[0].Data, want) {
			t.Errorf("%s: events %v, want one of %v", c.path, events, want)
		}
		if current["event_seq"] != 1 || current["screen_hash"] != "h1" {
			t.Errorf("%s: the current screen is %v", c.path, current)
		}
	}
}
