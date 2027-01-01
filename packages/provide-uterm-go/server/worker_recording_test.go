//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

type captureExternalFrames struct {
	SessionRegistry
	frames chan map[string]any
}

func (r *captureExternalFrames) OpenExternalRecording(id string, _ hub.WorkerWS) WorkerRecording {
	if id != "outside" {
		return nil
	}
	return r
}

func (r *captureExternalFrames) Record(_ context.Context, frame map[string]any) { r.frames <- frame }
func (r *captureExternalFrames) Close()                                         { close(r.frames) }

func TestExternalWorkerRecordsDecodedFrames(t *testing.T) {
	recording := &captureExternalFrames{frames: make(chan map[string]any, 2)}
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		recording.SessionRegistry = deps.Registry
		deps.Registry = recording
	})
	ts.reg.add("outside", "admin1", "public")
	ts.reg.defs["outside"].ConnectorType = "external"
	base, stop := wsServer(t, ts)
	defer stop()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	conn, _, err := websocket.Dial(ctx, base+"/ws/worker/outside/term", nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = conn.CloseNow() }()
	snap, err := controlchannel.EncodeControlFrame(map[string]any{"type": "snapshot", "screen": "ready"})
	if err != nil {
		t.Fatal(err)
	}
	if err = conn.Write(ctx, websocket.MessageText, []byte("ready"+snap)); err != nil {
		t.Fatal(err)
	}
	for _, kind := range []string{"term", "snapshot"} {
		select {
		case frame := <-recording.frames:
			if frame["type"] != kind || frame[map[string]string{"term": "data", "snapshot": "screen"}[kind]] != "ready" {
				t.Fatalf("recorded %+v, want %s", frame, kind)
			}
		case <-ctx.Done():
			t.Fatal(ctx.Err())
		}
	}
	_ = conn.CloseNow()
	select {
	case _, ok := <-recording.frames:
		if ok {
			t.Fatal("unexpected extra frame")
		}
	case <-ctx.Done():
		t.Fatal("recording did not close")
	}
}

func TestExternalTunnelDiscardsRepaintUnderPolicy(t *testing.T) {
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, d *Deps) {
		d.Hub = hub.NewTermHub(hub.TermHubConfig{OutputPolicyGate: hub.DefaultRulesOutputPolicyGate{}})
	})
	wc := new(tunnelWorkerConn)
	st := hub.NewWorkerTermState()
	st.WorkerWS = wc
	ts.hub.Registry.Put("outside", st)
	ts.srv.handleTunnelControl(t.Context(), "outside", wc, []byte(`{"type":"snapshot","screen":"plain","ansi_repaint":"styled"}`))
	if _, ok := st.LastSnapshot["ansi_repaint"]; ok || st.LastSnapshot["screen"] != "plain" {
		t.Fatalf("unexpected snapshot: %v", st.LastSnapshot)
	}
}
