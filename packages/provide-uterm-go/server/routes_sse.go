//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
)

// sseHeartbeatInterval matches the Python _HEARTBEAT_S. A var so tests can
// observe a heartbeat without waiting 15 s.
var sseHeartbeatInterval = 15 * time.Second

// registerSSERoutes wires the SSE event stream. Port of sse.py.
func (s *Server) registerSSERoutes(mux *routetable.Table) {
	mux.HandleFunc("GET /api/sessions/{session_id}/events/stream", s.atReaderDoor("session_id", s.shared(s.handleEventStream)))
}

func (s *Server) handleEventStream(w http.ResponseWriter, r *http.Request) {
	a := asked{r: r}
	types, wanted := a.text("event_types", 500), a.text("pattern", 200)
	if a.refused(w) {
		return
	}
	id, ok := s.readableSession(w, r)
	if !ok {
		return
	}
	pattern, ok := watchPattern(w, wanted)
	if !ok {
		return
	}
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set("X-Accel-Buffering", "no")

	flusher, canFlush := w.(http.Flusher)

	bus := s.deps.Hub.EventBus()
	if bus == nil {
		// No event bus configured → an empty stream that closes at once.
		w.WriteHeader(http.StatusOK)
		return
	}
	source, ok := s.openEvents(w, r, bus, id, types, pattern)
	if !ok {
		return
	}
	defer source.Close()
	w.WriteHeader(http.StatusOK)
	// Flush the headers immediately so the client's response is delivered before
	// the first event (SSE clients block on Do() until headers arrive).
	if canFlush {
		flusher.Flush()
	}

	ticker := time.NewTicker(sseHeartbeatInterval)
	defer ticker.Stop()
	for {
		select {
		case <-r.Context().Done():
			return
		case <-ticker.C:
			if !sseWrite(w, flusher, canFlush, []byte(`{"type":"heartbeat"}`)) {
				return
			}
		case <-source.Ready():
			evt := source.Take()
			if evt == nil {
				sseWrite(w, flusher, canFlush, []byte(`{"type":"worker_disconnected"}`))
				return
			}
			evt, err := source.show(r.Context(), evt)
			if err != nil {
				// What must be hidden is no longer known; the reader may ask again.
				s.logger.Warn("events_output_policy_unavailable", "worker_id", id, "error", err.Error())
				return
			}
			if evt == nil {
				continue
			}
			data, _ := json.Marshal(evt) // the bus holds nothing that is not JSON
			if !sseWrite(w, flusher, canFlush, data) {
				return
			}
		}
	}
}

// sseWrite writes one `data: <payload>\n\n` SSE frame, flushing when possible.
// Returns false when the write fails (client gone).
func sseWrite(w http.ResponseWriter, flusher http.Flusher, canFlush bool, payload []byte) bool {
	// In one piece: what ends the stream goes out between two of them.
	if _, err := w.Write(append(append([]byte("data: "), payload...), "\n\n"...)); err != nil {
		return false
	}
	if canFlush {
		flusher.Flush()
	}
	return true
}
