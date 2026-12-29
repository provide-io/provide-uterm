//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/shell"
)

// terminalPage is somebody's page of a session.
type terminalPage struct {
	*provenServer
	conn *websocket.Conn

	mu      sync.Mutex
	printed string
	control map[string]document // the last of each type
}

// page opens the terminal of the session, and returns once the server has greeted it.
func (s *provenServer) page(id string) *terminalPage {
	s.Helper()
	conn, status := s.dial("/ws/browser/"+id+"/term", ask{}.headers())
	if conn == nil {
		s.Fatalf("no page of %s: %d", id, status)
	}
	p := &terminalPage{provenServer: s, conn: conn, control: map[string]document{}}
	go p.read()
	if !s.eventually(func() bool { return p.last("hello") != nil }) {
		s.Fatalf("%s: no hello", id)
	}
	return p
}

func (p *terminalPage) read() {
	decoder := controlchannel.NewDecoder(controlchannel.DecoderOptions{})
	for {
		_, raw, err := p.conn.Read(context.Background())
		if err != nil {
			return
		}
		events, _ := decoder.Feed(string(raw))
		p.mu.Lock()
		for _, event := range events {
			switch event := event.(type) {
			case controlchannel.DataChunk:
				p.printed += event.Data
			case controlchannel.ControlChunk:
				kind, _ := event.Control["type"].(string)
				p.control[kind] = event.Control
			}
		}
		p.mu.Unlock()
	}
}

func (p *terminalPage) last(kind string) document {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.control[kind]
}

// types sends keys, and says whether the terminal then prints wanted. What it printed
// before does not count.
func (p *terminalPage) types(keys, wanted string) bool {
	p.Helper()
	p.mu.Lock()
	p.printed = ""
	p.mu.Unlock()
	if err := p.conn.Write(context.Background(), websocket.MessageText, []byte(controlchannel.EncodeTerminalData(keys))); err != nil {
		p.Fatal(err)
	}
	return p.eventually(func() bool { return strings.Contains(p.text(), wanted) })
}

func (p *terminalPage) text() string {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.printed
}

// startUshell makes a ushell session, and returns its page once it can be typed into.
func (s *provenServer) startUshell(id string) *terminalPage {
	s.Helper()
	made := s.do(ask{path: sessionsPath, body: document{"session_id": id, "connector_type": "ushell", "auto_start": true}})
	if made.status != http.StatusOK {
		s.Fatalf("%d %s", made.status, made.body)
	}
	if !s.eventually(func() bool { return s.hub.HasWorkerHello(id) }) {
		s.Fatalf("%s has no worker", id)
	}
	return s.page(id)
}

// A ushell session runs its commands in the server, for an admin.
func TestAUshellSession(t *testing.T) {
	recording := "{\"version\": 2}\n[0, \"o\", \"<tick>\"]\n[0.05, \"o\", \"<tock>\"]\n"
	never := make(chan struct{})
	pages := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/never" {
			select {
			case <-never:
			case <-r.Context().Done():
				close(never)
			}
			return
		}
		_, _ = w.Write([]byte(recording))
	}))
	defer pages.Close()
	proof{ask: func(s *provenServer) any {
		page := s.startUshell("u1")
		if hello := page.last("hello"); hello["worker_online"] != true || hello["input_mode"] != "open" {
			t.Errorf("hello %v", hello)
		}
		for keys, wanted := range map[string]string{
			"help\r":     "ushell commands",
			"py 1 + 1\r": "unknown command: 'py'",
			"env\r":      "(empty context)",
		} {
			if !page.types(keys, wanted) {
				t.Errorf("%q: %q", keys, page.text())
			}
		}

		// An animation goes on until Ctrl+C, and nothing of it comes after the prompt.
		if !page.types("cast --loop "+pages.URL+"\r", "<tock>"+shell.ClearScreen+"<tick>") {
			t.Fatalf("no animation: %q", page.text())
		}
		latecomer := func() bool {
			screen, _ := s.do(ask{path: "/api/sessions/u1/snapshot?wait_ms=500"}).object["screen"].(string)
			return strings.Contains(screen, "<t")
		}
		if !s.eventually(latecomer) {
			t.Error("somebody who comes now sees nothing of it")
		}
		if !page.types("\x03", "^C\r\n"+shell.Prompt) {
			t.Fatalf("not ended: %q", page.text())
		}
		time.Sleep(aWhile)
		if !strings.HasSuffix(page.text(), "^C\r\n"+shell.Prompt) {
			t.Errorf("after the end: %q", page.text())
		}

		// The holder of a lease types, and a command that waits for the web holds up nobody.
		s.do(ask{path: "/api/sessions/u1/mode", body: document{"input_mode": "hijack"}})
		taken := s.do(ask{path: "/worker/u1/hijack/acquire", body: document{}})
		held, _ := taken.object["hijack_id"].(string)
		if sent := s.do(ask{path: "/worker/u1/hijack/" + held + "/send", body: document{"keys": "fetch " + pages.URL + "/never\r"}}); sent.status != http.StatusOK {
			t.Fatalf("a lease: %d %s, %d %s", taken.status, taken.body, sent.status, sent.body)
		}
		// Clearing goes another way than what is typed, and might come before it.
		if !s.eventually(func() bool { return strings.HasSuffix(page.text(), "/never\r\n") }) {
			t.Fatalf("the holder of a lease types, and the page shows %q", page.text())
		}
		if released := s.do(ask{path: "/worker/u1/hijack/" + held + "/release", body: document{}}); released.status != http.StatusOK {
			t.Errorf("released: %d %s", released.status, released.body)
		}
		if cleared := s.do(ask{path: "/api/sessions/u1/clear", method: http.MethodPost}); cleared.status != http.StatusOK {
			t.Errorf("cleared: %d %s", cleared.status, cleared.body)
		}
		if !s.eventually(func() bool { return strings.HasSuffix(page.text(), shell.ClearScreen+shell.Prompt) }) {
			t.Errorf("cleared, and the page shows %q", page.text())
		}
		s.do(ask{path: "/api/sessions/u1", method: http.MethodDelete})
		select {
		case <-never:
		case <-time.After(patience):
			t.Error("the session is gone and its command still waits")
		}

		for name, claims := range map[string]document{"a viewer": {"roles": "viewer"}, "an operator": {"roles": "operator"}} {
			made := s.do(ask{path: sessionsPath, claims: claims, body: document{"session_id": "u2", "connector_type": "ushell"}})
			if made.status != http.StatusForbidden {
				t.Errorf("%s: %d %s", name, made.status, made.body)
			}
		}
		return nil
	}}.answer(t, document{})
}

func TestUshellKeepsHijackAfterWelcome(t *testing.T) {
	proof{ask: func(s *provenServer) any {
		made := s.do(ask{path: sessionsPath, body: document{"session_id": "locked", "connector_type": "ushell", "auto_start": true, "input_mode": "hijack"}})
		if made.status != http.StatusOK {
			t.Fatalf("create: %d %s", made.status, made.body)
		}
		// The banner follows the connector's welcome, so a new browser now
		// sees the mode after every startup frame has reached the hub.
		if !s.eventually(func() bool {
			screen, _ := s.do(ask{path: "/api/sessions/locked/snapshot?wait_ms=500"}).object["screen"].(string)
			return strings.Contains(screen, shell.Prompt)
		}) {
			t.Fatal("no shell prompt")
		}
		if hello := s.page("locked").last("hello"); hello["input_mode"] != "hijack" {
			t.Errorf("input mode after welcome: %v", hello["input_mode"])
		}
		return nil
	}}.answer(t, document{})
}
