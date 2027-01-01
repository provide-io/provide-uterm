//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"strings"
	"testing"
)

func TestExternalWorkerHello(t *testing.T) {
	h := hub.NewTermHub(hub.TermHubConfig{})
	reg := newFakeRegistry()
	reg.add("worker", "alice", "public")
	reg.defs["worker"].ConnectorType = "external"
	st := hub.NewWorkerTermState()
	h.Registry.Put("worker", st)
	srv := Server{deps: Deps{Hub: h, Registry: reg}}
	if srv.handleWorkerHello(t.Context(), nil, "worker", map[string]any{"input_mode": "open"}) || st.InputMode != "hijack" || !h.HasWorkerHello("worker") {
		t.Fatal("hello did not preserve exclusive input")
	}
}

func TestExternalInputMode(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.setupWorker(t, "ext")
	ts.reg.defs["ext"].ConnectorType = "external"
	rec := ts.do("POST", "/worker/ext/input_mode", `{"input_mode":"open"}`, adminHeaders())
	if rec.Code != 200 || !strings.Contains(rec.Body.String(), `"input_mode":"hijack"`) {
		t.Fatal(rec.Body.String())
	}
}

func TestExternalSnapshotPolicy(t *testing.T) {
	for _, gate := range []hub.OutputPolicyGate{nil, hub.DefaultRulesOutputPolicyGate{}} {
		h := hub.NewTermHub(hub.TermHubConfig{OutputPolicyGate: gate})
		s := Server{deps: Deps{Hub: h}, clock: newTestServer(t, nil).srv.clock}
		wc := new(workerConn)
		st := hub.NewWorkerTermState()
		st.WorkerWS = wc
		h.Registry.Put("w", st)
		msg := map[string]any{"type": "snapshot", "screen": "plain", "ansi_repaint": "styled"}
		if s.dispatchWorkerControl(t.Context(), wc, "w", controlchannel.ControlChunk{Control: msg}, nil) {
			t.Fatal("unexpected rejection")
		}
		got, ok := st.LastSnapshot["ansi_repaint"].(string)
		if ok != (gate == nil) || (ok && got != "styled") {
			t.Fatalf("unexpected repaint %q", got)
		}
	}
}
