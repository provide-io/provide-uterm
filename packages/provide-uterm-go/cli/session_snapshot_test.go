//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"net/http"
	"strings"
	"testing"
)

// screenOf is what the session shows now, "" without a connector.
func screenOf(r *SessionRegistryImpl, id string) string {
	r.mu.Lock()
	defer r.mu.Unlock()
	if e, ok := r.entries[id]; ok && e.conn != nil {
		return e.conn.Snapshot().Screen
	}
	return ""
}

// What a hosted session prints is on the screen that the API answers with, soon
// after and unasked; once it is cleared, it is gone.
func TestTheAPIShowsWhatAHostedSessionPrinted(t *testing.T) {
	proof{ask: func(s *provenServer) any {
		shows := func(text string) bool {
			said := s.do(ask{path: "/api/sessions/s1/snapshot"})
			screen, there := said.object["screen"].(string)
			return there && strings.Contains(screen, text)
		}
		made := s.do(ask{path: "/api/sessions", body: document{
			"session_id": "s1", "connector_type": "shell", "auto_start": true, "input_mode": "open",
		}})
		if made.status != http.StatusOK {
			t.Fatalf("%d %s", made.status, made.body)
		}
		if !s.eventually(func() bool { return s.hub.HasWorkerHello("s1") }) {
			t.Fatal("the session is no worker")
		}
		// Asked once: from here on nobody asks the worker for its screen.
		s.do(ask{path: "/api/sessions/s1/snapshot?wait_ms=1000"})
		s.registry.mu.Lock()
		conn := s.registry.entries["s1"].conn
		s.registry.mu.Unlock()
		if err := conn.HandleInput(t.Context(), "help\r"); err != nil {
			t.Fatal(err)
		}
		if !s.eventually(func() bool { return shows("help") }) {
			t.Error("what was printed is not shown")
		}
		s.do(ask{path: "/api/sessions/s1/clear", method: http.MethodPost})
		if !s.eventually(func() bool { return !shows("help") }) {
			t.Error("what was cleared is still shown")
		}
		return nil
	}}.answer(t, document{})
}
