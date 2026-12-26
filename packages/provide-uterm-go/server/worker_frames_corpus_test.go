//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// stoppedWall is a clock whose wall time stands still.
type stoppedWall struct {
	hub.Clock
	now float64
}

func (c stoppedWall) Wall() float64 { return c.now }

// TestWorkerFramesCorpus replays workerframes_golden: what comes of the frames of
// a worker or a tunnel that nobody can read. One is dropped, and ends nothing.
func TestWorkerFramesCorpus(t *testing.T) {
	type row struct {
		Name, Payload string
		Closed        *int
		Viewer        []map[string]any
	}
	var now float64
	var stillHere string
	decodeCorpus(t, "workerframes", "now", &now)
	decodeCorpus(t, "workerframes", "still_here", &stillHere)
	overTunnel := func(channel byte) func(string) []byte {
		return func(text string) []byte {
			return tunnelclient.EncodeFrame(channel, []byte(text), tunnelclient.FlagData)
		}
	}
	for section, way := range map[string]struct {
		path        string
		kind        websocket.MessageType
		frame, data func(string) []byte
	}{
		"worker": {
			"/ws/worker/w1/term", websocket.MessageText,
			func(text string) []byte { return fmt.Appendf(nil, "\x10\x02%08x:%s", len(text), text) },
			func(text string) []byte { return []byte(text) },
		},
		"tunnel_http": {
			"/tunnel/w1", websocket.MessageBinary,
			overTunnel(tunnelclient.ChannelHTTP), overTunnel(tunnelclient.ChannelData),
		},
		"tunnel_control": {
			"/tunnel/w1", websocket.MessageBinary,
			overTunnel(tunnelclient.ChannelControl), overTunnel(tunnelclient.ChannelData),
		},
	} {
		var rows []row
		decodeCorpus(t, "workerframes", section, &rows)
		for _, row := range rows {
			t.Run(section+"/"+row.Name, func(t *testing.T) {
				ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
					deps.Clock = stoppedWall{deps.Clock, now}
				})
				ts.reg.add("w1", "admin1", "public")
				base, stop := wsServer(t, ts)
				defer stop()
				ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
				defer cancel()
				viewer := dialBrowser(t, ctx, base+"/ws/browser/w1/term", "ann", "operator")
				defer func() { _ = viewer.conn.CloseNow() }()
				viewer.joined(t, ctx)
				worker, _, err := websocket.Dial(ctx, base+way.path, nil)
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = worker.CloseNow() }()
				viewer.waitFrame(t, "worker_connected", 5*time.Second)
				for _, message := range [][]byte{way.frame(row.Payload), way.data(stillHere)} {
					_ = worker.Write(ctx, way.kind, message) // the second may find the connection closed
				}

				if row.Closed != nil {
					for err == nil {
						_, _, err = worker.Read(ctx)
					}
					var closed websocket.CloseError
					if !errors.As(err, &closed) || int(closed.Code) != *row.Closed {
						t.Errorf("closed with %v, want %d", err, *row.Closed)
					}
				}
				seen := []map[string]any{}
				for ended := false; !ended; {
					select {
					case frame := <-viewer.frames:
						if ended = frame["type"] == "worker_disconnected"; !ended {
							seen = append(seen, frame)
						} else if row.Closed == nil {
							t.Error("the worker is gone")
						}
					case got := <-viewer.data:
						if ended = true; row.Closed != nil || got != stillHere {
							t.Errorf("the viewer got %q", got)
						}
					case <-ctx.Done():
						t.Fatal("the viewer hears no more")
					}
				}
				for len(viewer.frames) > 0 {
					seen = append(seen, <-viewer.frames)
				}
				for _, frame := range seen {
					if frame["type"] == "hijack_state" { // which leaves out what is null; see frames
						for _, name := range []string{"owner", "lease_expires_at"} {
							if _, given := frame[name]; !given {
								frame[name] = nil
							}
						}
					}
				}
				raw, _ := json.Marshal(seen)
				var got []map[string]any
				if err := json.Unmarshal(raw, &got); err != nil || !reflect.DeepEqual(got, row.Viewer) {
					t.Errorf("the viewer got\n     %.600v\nwant %.600v", got, row.Viewer)
				}
			})
		}
	}
}

// TestTunnelDataCorpus replays workerframes_golden § tunnel_data: a character may be
// cut into two frames of its channel.
func TestTunnelDataCorpus(t *testing.T) {
	var rows []struct {
		Name   string
		Ends   bool
		Frames []struct {
			Channel, Flags byte
			Hex            string
		}
		Shown string
	}
	decodeCorpus(t, "workerframes", "tunnel_data", &rows)
	for _, row := range rows {
		t.Run(row.Name, func(t *testing.T) {
			ts := newTestServer(t, nil)
			ts.reg.add("w1", "admin1", "public")
			base, stop := wsServer(t, ts)
			defer stop()
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			agent, _, err := websocket.Dial(ctx, base+"/tunnel/w1", nil)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = agent.CloseNow() }()
			viewer := dialBrowser(t, ctx, base+"/ws/browser/w1/term", "ann", "operator")
			defer func() { _ = viewer.conn.CloseNow() }()
			viewer.joined(t, ctx)
			send := func(channel, flags byte, payload []byte) {
				if err := agent.Write(ctx, websocket.MessageBinary, tunnelclient.EncodeFrame(channel, payload, flags)); err != nil {
					t.Fatal(err)
				}
			}
			for _, frame := range row.Frames {
				payload, _ := hex.DecodeString(frame.Hex)
				send(frame.Channel, frame.Flags, payload)
			}
			end := "worker_disconnected"
			if row.Ends {
				_ = agent.Close(websocket.StatusNormalClosure, "")
			} else {
				send(tunnelclient.ChannelControl, tunnelclient.FlagData, []byte(`{"type":"open","input_mode":"open"}`))
				end = "hijack_state"
			}
			viewer.waitFrame(t, end, 5*time.Second)
			shown := ""
			for len(viewer.data) > 0 {
				shown += <-viewer.data
			}
			if shown != row.Shown {
				t.Errorf("shown %q, want %q", shown, row.Shown)
			}
		})
	}
}

// TestSafeFloatCorpus replays safefloat_golden: how a time of a worker is read.
func TestSafeFloatCorpus(t *testing.T) {
	var byDefault float64
	var rows []struct {
		Name   string
		Value  any
		Result float64
	}
	decodeCorpus(t, "safefloat", "default", &byDefault)
	decodeCorpus(t, "safefloat", "values", &rows)
	for _, row := range rows {
		if got := safeFloat(row.Value, byDefault); got != row.Result {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Result)
		}
	}
}

// Whoever runs a tunnel shows the viewers what goes through it by HTTP. No other
// frame of theirs is taken from the channel for that: it would be believed to be the
// server's own word, of who drives the session for one.
func TestATunnelForgesNoFrameOfTheServer(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("w1", "admin1", "public")
	base, stop := wsServer(t, ts)
	defer stop()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	viewer := dialBrowser(t, ctx, base+"/ws/browser/w1/term", "ann", "operator")
	defer func() { _ = viewer.conn.CloseNow() }()
	viewer.joined(t, ctx)
	worker, _, err := websocket.Dial(ctx, base+"/tunnel/w1", nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = worker.CloseNow() }()
	viewer.waitFrame(t, "worker_connected", 5*time.Second)
	for _, kind := range []string{"hijack_state", "hello", "snapshot", "error", "", "HTTP_req", " http_req", "http_req"} {
		payload, _ := json.Marshal(map[string]any{"type": kind, "hijacked": true, "owner": "me"})
		if err := worker.Write(ctx, websocket.MessageBinary, tunnelclient.EncodeFrame(tunnelclient.ChannelHTTP, payload, tunnelclient.FlagData)); err != nil {
			t.Fatal(err)
		}
	}
	for kind := any(nil); kind != "http_req"; {
		select {
		case frame := <-viewer.frames:
			if kind = frame["type"]; kind != "http_req" {
				t.Errorf("the viewer got %v", frame)
			}
		case <-ctx.Done():
			t.Fatal("the request did not arrive")
		}
	}
	for _, event := range ts.hub.GetRecentEvents(ctx, "w1", 100) {
		if data, _ := event["data"].(map[string]any); data["_channel"] == "http" && event["type"] != "http_req" {
			t.Errorf("the session's events have %v", event)
		}
	}
}
