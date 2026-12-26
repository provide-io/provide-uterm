//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"fmt"
	"net/http"
	"strings"
	"sync"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/shell"
)

// hanging is a web server that does not answer. asked is closed with the first request,
// and ended when its asker has given up.
type hanging struct{ asked, ended chan struct{} }

func (h hanging) RoundTrip(req *http.Request) (*http.Response, error) {
	close(h.asked)
	<-req.Context().Done()
	close(h.ended)
	return nil, req.Context().Err()
}

// hub keeps what a connector says.
type hub struct {
	mu   sync.Mutex
	said []string
}

func (h *hub) hear(frames []map[string]any) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for _, frame := range frames {
		h.said = append(h.said, fmt.Sprintf("%v %v%v", frame["type"], frame["input_mode"], frame["data"]))
	}
}

func (h *hub) all() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return strings.Join(h.said, "\n")
}

func TestUshellConnector(t *testing.T) {
	web := hanging{make(chan struct{}), make(chan struct{})}
	built, err := Build("s1", "S", "ushell", map[string]any{UshellWebKey: web, "whatever": 1})
	if err != nil {
		t.Fatal(err)
	}
	c, heard := built.(Speaker), &hub{}
	if err := c.HandleInput(t.Context(), "help\r"); err != nil || c.IsConnected() || c.Session() != nil {
		t.Errorf("before the start: %v", err)
	}
	_ = c.SetMode("open") // nobody listens
	for range 2 {
		if err := c.Start(t.Context()); err != nil || !c.IsConnected() {
			t.Fatal(err)
		}
	}
	c.Listen(heard.hear)
	if _, err := c.(*UshellConnector).keys.Write([]byte("typed early")); err != nil {
		t.Error(err)
	}
	if err := c.Clear(); err != nil || c.Snapshot().Screen != shell.ClearScreen+shell.Prompt || heard.all() != "" {
		t.Errorf("before the hub knows its mode: %v, shows %q, says %q", err, c.Snapshot().Screen, heard.all())
	}
	if shown := c.Snapshot(); shown.Cols != 80 || shown.PromptDetected == nil || shown.CapturedAt == 0 ||
		c.Frame()["screen"] != shown.Screen {
		t.Errorf("%+v", shown)
	}
	if err := c.SetMode("hijack"); err != nil {
		t.Error(err)
	}
	welcome := "worker_hello hijack<nil>\nsnapshot <nil><nil>\nworker_hello hijack<nil>\nterm <nil>" + shell.Banner + shell.Prompt
	eventually(t, "the welcome", func() bool { return strings.HasPrefix(heard.all(), welcome) })

	for _, action := range []string{"pause", "resume", "step"} {
		if err := c.HandleControl(action); err != nil {
			t.Error(err)
		}
	}
	eventually(t, "the echo", func() bool { return strings.HasSuffix(heard.all(), "term <nil>typed early") })
	if err := c.Clear(); err != nil || c.Snapshot().Screen != shell.ClearScreen+shell.Prompt ||
		!strings.HasSuffix(heard.all(), "term <nil>typed early\nterm <nil>"+shell.ClearScreen+shell.Prompt) {
		t.Errorf("cleared: %v, shows %q, says %q", err, c.Snapshot().Screen, heard.all())
	}

	// A command that waits holds up nobody, and ends with the session.
	if err := c.HandleInput(t.Context(), "fetch http://web.example/\r"); err != nil {
		t.Error(err)
	}
	<-web.asked
	eventually(t, "the echo", func() bool { return strings.HasSuffix(heard.all(), "fetch http://web.example/\r\n") })
	if !strings.Contains(c.Analysis(), "session: s1") {
		t.Error(c.Analysis())
	}
	for range 2 {
		if err := c.Stop(t.Context()); err != nil || c.IsConnected() {
			t.Error(err)
		}
	}
	<-web.ended
}
