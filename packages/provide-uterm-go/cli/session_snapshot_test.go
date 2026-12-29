//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"net/http"
	"net/url"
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
		if err := conn.HandleInput(t.Context(), "good morning\r"); err != nil {
			t.Fatal(err)
		}
		if !s.eventually(func() bool { return shows("good morning") }) {
			t.Error("what was printed is not shown")
		}
		s.do(ask{path: "/api/sessions/s1/clear", method: http.MethodPost})
		if !s.eventually(func() bool { return !shows("good morning") }) {
			t.Error("what was cleared is still shown")
		}
		return nil
	}}.answer(t, document{})
}

// An id may be in any language, wherever the id is used.
func TestASessionIsNamedInAnyLanguage(t *testing.T) {
	proof{ask: func(s *provenServer) any {
		const id = "\u00e9t\u00e9-\u0416\u4e2d"
		made := s.do(ask{path: "/api/sessions", body: document{
			"session_id": id, "connector_type": "shell", "auto_start": true, "input_mode": "hijack",
		}})
		if made.status != http.StatusOK || made.object["session_id"] != id {
			t.Fatalf("%d %s", made.status, made.body)
		}
		if !s.eventually(func() bool { return s.hub.HasWorkerHello(id) }) {
			t.Fatal("the session is no worker")
		}
		for _, path := range []string{"", "/snapshot?wait_ms=1000", "/events"} {
			if said := s.do(ask{path: "/api/sessions/" + url.PathEscape(id) + path}); said.status != http.StatusOK {
				t.Errorf("%s: %d %s", path, said.status, said.body)
			}
		}
		if lease := s.do(ask{path: "/worker/" + url.PathEscape(id) + "/hijack/acquire", body: document{}}); lease.status != http.StatusOK {
			t.Errorf("a lease: %d %s", lease.status, lease.body)
		}
		return nil
	}}.answer(t, document{})
}
