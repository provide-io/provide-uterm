//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"errors"
	"net/http"
	"strings"
	"syscall"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
)

// A shell session is the demonstration, at every way to one: it answers, a hijack and
// the input mode show, and no program is started for it.
func TestAShellSessionIsADemonstration(t *testing.T) {
	proof{ask: func(s *provenServer) any {
		screen := func(id string) string {
			shown, _ := s.do(ask{path: "/api/sessions/" + id + "/snapshot"}).object["screen"].(string)
			return shown
		}
		profile := s.do(ask{path: "/api/profiles", body: document{"name": "p", "connector_type": "shell"}})
		made := map[string]string{"configured": "one"}
		for name, request := range map[string]ask{
			"created":        {path: "/api/sessions", body: document{"session_id": "s1", "connector_type": "shell", "auto_start": true}},
			"quick connect":  {path: "/api/connect", body: document{"connector_type": "shell"}},
			"from a profile": {path: "/api/profiles/" + profile.object["profile_id"].(string) + "/connect", body: document{}},
		} {
			answer := s.do(request)
			id, there := answer.object["session_id"].(string)
			if answer.status != http.StatusOK || !there {
				t.Fatalf("%s: %d %s", name, answer.status, answer.body)
			}
			made[name] = id
		}
		for name, id := range made {
			if !s.eventually(func() bool { return strings.Contains(screen(id), "Input mode set to Shared input.") }) {
				t.Errorf("%s: %q", name, screen(id))
			}
			if _, err := syscall.Wait4(-1, nil, syscall.WNOHANG, nil); !errors.Is(err, syscall.ECHILD) {
				t.Errorf("%s: a program was started: %v", name, err)
			}
		}
		refused := s.do(ask{path: "/api/connect", body: document{"connector_type": "shell", "command": "/bin/sh"}})
		id, _ := refused.object["session_id"].(string)
		failure := func() string { return s.do(ask{path: "/api/sessions/" + id}).body }
		if !s.eventually(func() bool { return strings.Contains(failure(), "unknown shell connector_config keys: ['command']") }) {
			t.Errorf("a command: %s", failure())
		}

		const lease = "/worker/s1/hijack/"
		s.do(ask{path: "/api/sessions/s1/mode", body: document{"input_mode": "hijack"}})
		taken := s.do(ask{path: lease + "acquire", body: document{}})
		held, _ := taken.object["hijack_id"].(string)
		if held == "" || !s.eventually(func() bool { return strings.Contains(screen("s1"), "Paused for hijack") }) {
			t.Fatalf("a lease: %d %s\n%s", taken.status, taken.body, screen("s1"))
		}
		s.do(ask{path: lease + held + "/send", body: document{"keys": "/nick ada\r"}})
		s.do(ask{path: lease + held + "/step", body: document{}})
		if !s.eventually(func() bool { return strings.Contains(screen("s1"), "single step #2") }) ||
			!strings.HasSuffix(screen("s1"), "\nada> ") {
			t.Errorf("typed: %s", screen("s1"))
		}
		s.do(ask{path: lease + held + "/release", body: document{}})
		if !s.eventually(func() bool { return strings.Contains(screen("s1"), "control: released") }) {
			t.Errorf("released: %s", screen("s1"))
		}

		// Whoever may type may set the mode, until the worker connects again.
		s.registry.mu.Lock()
		e := s.registry.entries["s1"]
		conn, link := e.conn.(connectors.Speaker), &hubLink{registry: s.registry, entry: e, bridge: e.bridge}
		s.registry.mu.Unlock()
		mode := func(label string) func() bool {
			return func() bool { return strings.Contains(screen("s1"), "Mode:\x1b[0m "+label) }
		}
		if err := conn.HandleInput(t.Context(), "/mode open\r"); err != nil || !s.eventually(mode("Shared input")) {
			t.Errorf("typed /mode open: %v\n%s", err, screen("s1"))
		}
		_ = link.Connected()
		if !s.eventually(mode("Exclusive hijack")) {
			t.Errorf("connected again: %s", screen("s1"))
		}
		return nil
	}}.answer(t, theOne(document{"auto_start": true}))
}

// A bridge resumes at the end of every connection, which is no news to a session that
// nobody paused.
func TestAWorkerIsResumedOnceForEveryPause(t *testing.T) {
	conn := newFakeConnector()
	w := &sessionWorker{conn: conn}
	for _, hijacked := range []bool{false, true, true, false, false} {
		if err := w.SetHijacked(t.Context(), hijacked); err != nil {
			t.Fatal(err)
		}
	}
	if got := strings.Join(conn.controlActions(), " "); got != "pause pause resume" {
		t.Errorf("told %s", got)
	}
}
