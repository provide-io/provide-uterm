//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
)

type recordingGate struct{}

func (recordingGate) GetRedactionRules(context.Context, hub.PolicyContext) ([]hub.RedactionRule, error) {
	return []hub.RedactionRule{{Pattern: "sample", Replacement: "safe"}}, nil
}

func TestExternalRecording(t *testing.T) {
	ctx := t.Context()
	r := newTestRegistry(t)
	h := hub.NewTermHub(hub.TermHubConfig{OutputPolicyGate: recordingGate{}})
	r.SetHubLink(ctx, h, "", "")
	store := recording.NewInMemoryStore()
	r.SetRecording(store, nil)
	const id = "outside"
	ws := &idleWorker{}
	if r.OpenExternalRecording(id, ws) != nil {
		t.Fatal("recording without definition")
	}
	if _, err := r.CreateSession(ctx, map[string]any{"session_id": id, "connector_type": "external"}); err != nil {
		t.Fatal(err)
	}
	if r.OpenExternalRecording(id, ws) != nil {
		t.Fatal("recording for inactive socket")
	}
	if _, err := h.RegisterWorker(ctx, id, ws); err != nil {
		t.Fatal(err)
	}
	stream := r.OpenExternalRecording(id, ws)
	if stream == nil {
		t.Fatal("no recording")
	}
	defer stream.Close()
	stream.Record(ctx, map[string]any{"type": "term", "data": "sample stream"})
	stream.Record(ctx, map[string]any{"type": "snapshot", "screen": "sample screen", "ansi_repaint": "unfiltered", "raw_tail": "unfiltered"})
	if err := r.FlushRecording(id); err != nil {
		t.Fatal(err)
	}
	for _, kind := range []string{"term", "read"} {
		events := entriesOf(t, store, id, kind)
		encoded, err := json.Marshal(events)
		if err != nil || len(events) != 1 || !strings.Contains(string(encoded), "safe") || strings.Contains(string(encoded), "sample") || strings.Contains(string(encoded), "unfiltered") {
			t.Fatalf("%s: %s (%v)", kind, encoded, err)
		}
	}
	next := &idleWorker{}
	if _, err := h.RegisterWorker(ctx, id, next); err != nil {
		t.Fatal(err)
	}
	newer := r.OpenExternalRecording(id, next)
	if newer == nil {
		t.Fatal("replacement worker not recorded")
	}
	defer newer.Close()
	stream.Close()
	stream.Record(ctx, map[string]any{"type": "term", "data": "old"})
	newer.Record(ctx, map[string]any{"type": "term", "data": "new"})
	if err := r.FlushRecording(id); err != nil {
		t.Fatal(err)
	}
	events := entriesOf(t, store, id, "term")
	raw, _ := json.Marshal(events)
	if strings.Contains(string(raw), "old") || !strings.Contains(string(raw), "new") {
		t.Fatalf("replaced recording %s", raw)
	}
	if _, err := r.UpdateSession(ctx, id, map[string]any{"recording_enabled": false}); err != nil {
		t.Fatal(err)
	}
	newer.Record(ctx, map[string]any{"type": "term", "data": "disabled"})
	if len(entriesOf(t, store, id, "term")) != len(events) {
		t.Fatal("disabled stream recorded")
	}
	if err := r.DeleteSession(ctx, id); err != nil {
		t.Fatal(err)
	}
	newer.Record(ctx, map[string]any{"type": "term", "data": "deleted"})
	if len(entriesOf(t, store, id, "term")) != 0 {
		t.Fatal("deleted session recreated")
	}
}

type offlineRecordingGate struct{}

func (offlineRecordingGate) GetRedactionRules(context.Context, hub.PolicyContext) ([]hub.RedactionRule, error) {
	return nil, context.DeadlineExceeded
}

func TestExternalRecordingShutdown(t *testing.T) {
	ctx := t.Context()
	r := newTestRegistry(t)
	h := hub.NewTermHub(hub.TermHubConfig{OutputPolicyGate: offlineRecordingGate{}})
	r.SetHubLink(ctx, h, "", "")
	store := recording.NewInMemoryStore()
	r.SetRecording(store, nil)
	const id = "outside"
	if _, err := r.CreateSession(ctx, map[string]any{"session_id": id, "connector_type": "external", "recording_enabled": false}); err != nil {
		t.Fatal(err)
	}
	ws := &idleWorker{}
	if _, err := h.RegisterWorker(ctx, id, ws); err != nil {
		t.Fatal(err)
	}
	disabled := r.OpenExternalRecording(id, ws)
	if disabled == nil {
		t.Fatal("missing observer")
	}
	disabled.Close()
	if _, err := r.UpdateSession(ctx, id, map[string]any{"recording_enabled": true}); err != nil {
		t.Fatal(err)
	}
	stream := r.OpenExternalRecording(id, ws)
	if stream == nil {
		t.Fatal("missing active observer")
	}
	stream.Record(ctx, map[string]any{"type": "term", "data": "sample"})
	r.Shutdown(ctx)
	stream.Close()
	if len(entriesOf(t, store, id, "term")) != 0 {
		t.Fatal("recorded despite unavailable output policy")
	}
	if r.OpenExternalRecording(id, ws) != nil {
		t.Fatal("recording revived after shutdown")
	}
}

func TestExternalSessionAdoptsWorkerMode(t *testing.T) {
	ctx := t.Context()
	r, h := hubLinkedRegistry(t)
	const id = "outside"
	if _, err := h.RegisterWorker(ctx, id, &idleWorker{}); err != nil {
		t.Fatal(err)
	}
	if ok, err := h.SetWorkerHello(ctx, id, "open", nil); err != nil || !ok {
		t.Fatalf("initial mode: %v", err)
	}
	if h.Registry.Get(id).InputMode != "open" {
		t.Fatal("expected open worker before configuration")
	}
	st, err := r.CreateSession(ctx, map[string]any{"session_id": id, "connector_type": "external"})
	if err != nil || !st.Connected || st.InputMode != "hijack" || h.Registry.Get(id).InputMode != "hijack" {
		t.Fatalf("external session: %+v %v", st, err)
	}
}
