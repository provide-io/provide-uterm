//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"sync"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
)

// externalStreams serializes handoff to replacement workers with store
// close and retirement. No registry lock is held across recording I/O.
type externalStreams struct {
	mu      sync.Mutex
	retired bool
	current *externalRecording
}

type externalRecording struct {
	streams  *externalStreams
	recorder *sessionRecorder
	hub      *hub.TermHub
	worker   hub.WorkerWS
	id       string
	started  bool
}

// OpenExternalRecording is invoked only for accepted worker connections.
// A share with an unconfigured id never creates recording state.
func (r *SessionRegistryImpl) OpenExternalRecording(id string, worker hub.WorkerWS) server.WorkerRecording {
	r.mu.Lock()
	e := r.entries[id]
	if e == nil || e.def.ConnectorType != "external" || r.recording == nil || r.hub == nil {
		r.mu.Unlock()
		return nil
	}
	stream := &externalRecording{streams: &e.external, recorder: r.recorderFor(e), worker: worker, hub: r.hub, id: id}
	r.mu.Unlock()
	group := stream.streams
	group.mu.Lock()
	defer group.mu.Unlock()
	if group.retired || !stream.hub.IsActiveWorker(context.Background(), id, worker) {
		return nil
	}
	if group.current != nil {
		group.current.stop()
	}
	group.current = stream
	stream.syncRecording()
	return stream
}

func (g *externalStreams) retire() {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.retired = true
	if g.current != nil {
		g.current.stop()
		g.current = nil
	}
}

func (c *externalRecording) stop() {
	if c.started {
		c.recorder.AttemptEnded(nil)
		c.recorder.settle()
		c.started = false
	}
}

func (c *externalRecording) Close() {
	c.streams.mu.Lock()
	defer c.streams.mu.Unlock()
	if c.streams.current == c {
		c.stop()
		c.streams.current = nil
	}
}

func (c *externalRecording) syncRecording() bool {
	if !c.recorder.isEnabled() {
		c.stop()
		return false
	}
	if !c.started {
		c.recorder.AttemptStarted()
		c.recorder.warn(c.recorder.Connected())
		c.started = true
	}
	return true
}

func (c *externalRecording) Record(ctx context.Context, frame map[string]any) {
	rec := c.recorder
	if !rec.isEnabled() {
		c.streams.mu.Lock()
		if c.streams.current == c {
			c.stop()
		}
		c.streams.mu.Unlock()
		return
	}
	// Only persist the plain screen or the terminal stream. No auxiliary
	// repaint, raw tail, arbitrary metadata or client input is recorded here.
	snapshot := frame["type"] == "snapshot"
	text, _ := frame["data"].(string)
	if snapshot {
		text, _ = frame["screen"].(string)
	}
	filtered, err := c.hub.RedactTextForPrincipal(ctx, c.id, text, nil)
	if err != nil {
		return
	}
	c.streams.mu.Lock()
	defer c.streams.mu.Unlock()
	if c.streams.current != c || !c.hub.IsActiveWorker(ctx, c.id, c.worker) || !c.syncRecording() {
		return
	}
	if snapshot {
		safe := map[string]any{"type": "snapshot", "screen": filtered, "cols": frame["cols"], "rows": frame["rows"], "cursor": frame["cursor"], "ts": frame["ts"]}
		rec.mu.Lock()
		err = rec.logSnapshot(safe)
		rec.mu.Unlock()
		rec.warn(err)
		return
	}
	rec.warn(rec.FrameSent(filtered, map[string]any{"type": "term", "data": filtered}))
	rec.mu.Lock()
	err = rec.logEvent("term", map[string]any{"data": filtered})
	rec.mu.Unlock()
	rec.warn(err)
}
