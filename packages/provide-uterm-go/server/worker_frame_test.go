//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"maps"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

func frameText(t *testing.T, frame map[string]any) []byte {
	t.Helper()
	text, err := controlchannel.EncodeControlFrame(frame)
	if err != nil {
		t.Fatal(err)
	}
	return []byte(text)
}

// A frame that is not what its type says is neither kept nor shown. By default
// the worker goes on; told to reject, the server says why and hangs up.
func TestABadWorkerFrameIsIsolated(t *testing.T) {
	for _, policy := range []string{"", "drop", "reject"} {
		ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{
				Clock: deps.Clock, Logger: deps.Logger, OnMetric: deps.Metrics.Inc,
				AllowWorkersWithoutToken: true, WorkerFrameOnInvalid: policy,
			})
		})
		ts.reg.add("w1", "admin1", "public")
		base, stop := wsServer(t, ts)
		defer stop()
		ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
		defer cancel()
		worker, _, err := websocket.Dial(ctx, base+"/ws/worker/w1/term", nil)
		if err != nil {
			t.Fatal(err)
		}
		defer func() { _ = worker.CloseNow() }()
		for _, frame := range []map[string]any{
			{"type": "snapshot", "screen": "bad", "cursor": map[string]any{"x": "abc"}},
			{"type": "snapshot", "screen": "good", "surplus": "gone"},
		} {
			// The second write may find the connection closed.
			_ = worker.Write(ctx, websocket.MessageText, frameText(t, frame))
		}
		if policy == "reject" {
			said := ""
			for err == nil {
				var data []byte
				_, data, err = worker.Read(ctx)
				said += string(data)
			}
			var closed websocket.CloseError
			if !errors.As(err, &closed) || closed.Code != websocket.StatusUnsupportedData || closed.Reason != "invalid_frame" {
				t.Errorf("reject: closed with %v", err)
			}
			if !strings.Contains(said, `"reason":"invalid_frame"`) {
				t.Errorf("reject: said %q", said)
			}
			if current, _ := ts.hub.GetLastSnapshot(ctx, "w1", nil); current != nil {
				t.Errorf("reject: kept %v", current)
			}
		} else {
			var current map[string]any
			waitUntil(t, 5*time.Second, func() bool {
				current, _ = ts.hub.GetLastSnapshot(ctx, "w1", nil)
				return current != nil && current["screen"] == "good"
			})
			_, surplus := current["surplus"]
			if current["event_seq"] != 1 || current["cols"] != 80 || surplus {
				t.Errorf("%q: the current screen is %v", policy, current)
			}
		}
		if got := ts.metrics.Snapshot()["ws_worker_frame_invalid_total"]; got != 1 {
			t.Errorf("%q: counted %v", policy, got)
		}
	}
}

// A tunnel's bad screen is dropped too.
func TestABadTunnelScreenIsDropped(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("w1", "admin1", "public")
	base, stop := wsServer(t, ts)
	defer stop()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	worker, _, err := websocket.Dial(ctx, base+"/tunnel/w1", nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = worker.CloseNow() }()
	for _, frame := range []map[string]any{
		{"type": "snapshot", "screen": "bad", "raw_tail": 5},
		{"type": "snapshot", "screen": "good", "cursor": map[string]any{"x": 3, "y": 4}},
	} {
		control, err := tunnelclient.EncodeControl(frame)
		if err != nil {
			t.Fatal(err)
		}
		if err := worker.Write(ctx, websocket.MessageBinary, control); err != nil {
			t.Fatal(err)
		}
	}
	var current map[string]any
	waitUntil(t, 5*time.Second, func() bool {
		current, _ = ts.hub.GetLastSnapshot(ctx, "w1", nil)
		return current != nil && current["screen"] == "good"
	})
	if current["event_seq"] != 1 || current["rows"] != 25 {
		t.Errorf("the current screen is %v", current)
	}
}

// What the reference's builder makes of each input. want has what differs from
// the frame of an empty message, nil for one that it refuses.
func TestBuildWorkerFrame(t *testing.T) {
	const now = 7.0
	plain := `{"type":"snapshot","screen":"","cursor":{"x":0,"y":0},"cols":80,"rows":25,"screen_hash":"",` +
		`"cursor_at_end":true,"has_trailing_space":false,"prompt_detected":null,"raw_tail":null,` +
		`"chunks_read":null,"bytes_read":null,"ts":7}`
	for _, c := range []struct{ given, want string }{
		{`{}`, `{}`},
		{`{"screen":null}`, `{"screen":"None"}`},
		{`{"screen":5}`, `{"screen":"5"}`},
		{`{"screen":true}`, `{"screen":"True"}`},
		{`{"cursor":null}`, `{"cursor":null}`},
		{`{"cursor":"x"}`, ``},
		{`{"cursor":[1]}`, ``},
		{`{"cursor":{}}`, `{"cursor":{}}`},
		{`{"cursor":{"x":"3","y":" 4 "}}`, `{"cursor":{"x":3,"y":4}}`},
		{`{"cursor":{"x":3.0,"y":true}}`, `{"cursor":{"x":3,"y":1}}`},
		{`{"cursor":{"x":3.5}}`, ``},
		{`{"cursor":{"x":null}}`, ``},
		{`{"cursor":{"x":"abc"}}`, ``},
		{`{"cursor":{"x":"3.0"}}`, `{"cursor":{"x":3}}`},
		{`{"cursor":{"x":"3.5"}}`, ``},
		{`{"cursor":{"x":"+3"}}`, `{"cursor":{"x":3}}`},
		{`{"cursor":{"x":"-3"}}`, `{"cursor":{"x":-3}}`},
		{`{"cursor":{"x":"1_0"}}`, `{"cursor":{"x":10}}`},
		{`{"cursor":{"x":""}}`, ``},
		{`{"cursor":{"z":1}}`, `{"cursor":{"z":1}}`},
		{`{"cursor":{"x":"1e2"}}`, ``},
		{`{"cursor":{"x":"3."}}`, ``},
		{`{"cursor":{"x":".0"}}`, ``},
		{`{"cursor":{"x":1e+30}}`, ``},
		{`{"cursor":{"x":[]}}`, ``},
		{`{"cursor":{"x":"\u0663"}}`, ``},
		{`{"cursor":{"x":"0x1"}}`, ``},
		{`{"cursor":{"x":"_1"}}`, ``},
		{`{"cursor":{"x":"007"}}`, `{"cursor":{"x":7}}`},
		{`{"cursor":{"x":"3.00"}}`, `{"cursor":{"x":3}}`},
		{`{"cursor":{"x":"1_0.0"}}`, `{"cursor":{"x":10}}`},
		{`{"cursor":{"x":"- 3"}}`, ``},
		{`{"cols":"100","rows":"abc"}`, `{"cols":100}`},
		{`{"cols":0,"rows":-1}`, `{}`},
		{`{"cols":100.9,"rows":0.5}`, `{"cols":100}`},
		{`{"cols":true,"rows":false}`, `{"cols":1}`},
		{`{"cols":null,"rows":[]}`, `{}`},
		{`{"cols":"1_00","rows":"+7"}`, `{"cols":100,"rows":7}`},
		{`{"cols":"100.0"}`, `{}`},
		{`{"cursor_at_end":null,"has_trailing_space":"x"}`, `{"cursor_at_end":false,"has_trailing_space":true}`},
		{`{"cursor_at_end":0,"has_trailing_space":[0]}`, `{"cursor_at_end":false,"has_trailing_space":true}`},
		{`{"cursor_at_end":"","has_trailing_space":{}}`, `{"cursor_at_end":false}`},
		{`{"cursor_at_end":[],"has_trailing_space":1}`, `{"cursor_at_end":false,"has_trailing_space":true}`},
		{`{"prompt_detected":[]}`, ``},
		{`{"prompt_detected":"x"}`, ``},
		{`{"prompt_detected":{"prompt_id":3}}`, `{"prompt_detected":{"prompt_id":3}}`},
		{`{"raw_tail":5}`, ``},
		{`{"raw_tail":"t"}`, `{"raw_tail":"t"}`},
		{`{"raw_tail":false}`, ``},
		{`{"chunks_read":5,"bytes_read":0}`, `{"chunks_read":5,"bytes_read":0}`},
		{`{"chunks_read":true,"bytes_read":"5"}`, `{}`},
		{`{"chunks_read":null,"bytes_read":-1}`, `{"bytes_read":-1}`},
		{`{"chunks_read":2.5}`, `{}`},
		{`{"ts":null}`, `{}`},
		{`{"ts":"1.5"}`, `{"ts":1.5}`},
		{`{"ts":"x"}`, `{}`},
		{`{"ts":true}`, `{"ts":1.0}`},
		{`{"ts":[]}`, `{}`},
		{`{"ts":-1}`, `{"ts":-1.0}`},
		{`{"ts":0}`, `{"ts":0.0}`},
		{`{"screen_hash":7}`, `{"screen_hash":"7"}`},
		{`{"extra":1,"event_seq":9,"worker_id":"x"}`, `{}`},
		{`{"type":"analysis"}`, `{"type":"analysis","formatted":"","raw":null,"ts":7}`},
		{`{"formatted":null,"type":"analysis"}`, `{"type":"analysis","formatted":"None","raw":null,"ts":7}`},
		{`{"formatted":3,"type":"analysis"}`, `{"type":"analysis","formatted":"3","raw":null,"ts":7}`},
		{`{"formatted":"f","raw":{"a":1},"ts":2,"extra":1,"type":"analysis"}`, `{"type":"analysis","formatted":"f","raw":{"a":1},"ts":2.0}`},
		{`{"raw":null,"ts":"x","type":"analysis"}`, `{"type":"analysis","formatted":"","raw":null,"ts":7}`},
		{`{"type":"status"}`, `{"type":"status","ts":7}`},
		{`{"a":1,"ts":null,"type":"status"}`, `{"type":"status","a":1,"ts":null}`},
		{`{"ts":"x","type":"status"}`, `{"type":"status","ts":"x"}`},
		{`{"ts":4,"type":"status"}`, `{"type":"status","ts":4}`},
	} {
		kind := "snapshot"
		base := plain
		for _, other := range []string{"analysis", "status"} {
			if strings.Contains(c.given, `"type":"`+other) {
				kind, base = other, "{}"
			}
		}
		want := object(t, base)
		if c.want != "" {
			maps.Copy(want, object(t, c.want))
		}
		// The tunnel's decoder gives float64, the control channel's the number as it was written.
		for _, written := range []bool{true, false} {
			given := object(t, c.given)
			if written {
				decoder := json.NewDecoder(strings.NewReader(c.given))
				decoder.UseNumber()
				given = nil
				if err := decoder.Decode(&given); err != nil {
					t.Fatal(err)
				}
			}
			given["type"] = kind
			built, err := buildWorkerFrame(given, c.given, now)
			if c.want == "" {
				if err == nil {
					t.Errorf("%s: %v, want it refused", c.given, built)
				}
				continue
			}
			text, _ := json.Marshal(built)
			if err != nil || !reflect.DeepEqual(object(t, string(text)), want) {
				t.Errorf("%s: %s, %v, want %v", c.given, text, err, want)
			}
		}
	}
	// As written, a float is no counter, and a tunnel's cannot be told from an integer.
	if got := ingestCounter(json.Number("5.0")); got != nil {
		t.Errorf("5.0 counts as %v", got)
	}
}

func object(t *testing.T, text string) map[string]any {
	t.Helper()
	var value map[string]any
	if err := json.Unmarshal([]byte(text), &value); err != nil {
		t.Fatal(err)
	}
	return value
}
