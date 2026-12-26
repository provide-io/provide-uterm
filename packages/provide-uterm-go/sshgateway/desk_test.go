//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"context"
	"crypto/ecdsa"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
)

const (
	officeID = "office"
	twoRows  = `[{"session_id":"build","display_name":"Build machine"},{"session_id":"logs","display_name":"logs"}]`
	alice    = `{"subject":"alice","role":"operator","sessions":` + twoRows + `}`

	greeting = "Signed in as alice (operator)\r\n"
	asked    = "Number, or q to leave: "
	listed   = "The sessions you may open:\r\n   1  Build machine  (build)\r\n   2  logs\r\n"
)

// opened is what the desk does with a terminal socket.
type opened func(t *testing.T, w http.ResponseWriter, r *http.Request)

// desk is a server that takes passes, and answers as a test says.
type desk struct {
	*httptest.Server
	t        *testing.T
	verifier *gatewaypass.Verifier

	mu sync.Mutex
	// known and person are the answers of the two doors: a JSON text, or a status first.
	known    func(fingerprint string) string
	person   string
	sockets  []opened // one for each time a terminal is opened
	sessions []string // that were opened
	passes   []*gatewaypass.Pass
}

func newDesk(t *testing.T, keys *Keys) *desk {
	t.Helper()
	d := &desk{t: t, person: alice, known: func(string) string { return `{"known":true}` }}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /api/gateway/key", func(w http.ResponseWriter, r *http.Request) {
		if pass := d.admit(w, r, gatewaypass.ActKey, ""); pass != nil {
			d.mu.Lock()
			known := d.known
			d.mu.Unlock()
			say(w, known(pass.Fingerprint))
		}
	})
	mux.HandleFunc("GET /api/gateway/sessions", func(w http.ResponseWriter, r *http.Request) {
		if d.admit(w, r, gatewaypass.ActSessions, "") != nil {
			say(w, d.person)
		}
	})
	mux.HandleFunc("GET /ws/browser/{id}/term", func(w http.ResponseWriter, r *http.Request) {
		if d.admit(w, r, gatewaypass.ActOpen, r.PathValue("id")) == nil {
			return
		}
		d.mu.Lock()
		d.sessions = append(d.sessions, r.PathValue("id"))
		if len(d.sockets) == 0 {
			d.mu.Unlock()
			t.Error("a terminal too many was opened")
			http.Error(w, "", http.StatusTeapot)
			return
		}
		next := d.sockets[0]
		d.sockets = d.sockets[1:]
		d.mu.Unlock()
		next(t, w, r)
	})
	d.Server = httptest.NewServer(mux)
	t.Cleanup(d.Close)
	d.verifier = &gatewaypass.Verifier{
		Gateways: map[string]*ecdsa.PublicKey{officeID: &keys.Pass.PublicKey}, Audience: d.URL, SkewS: 15,
		Allow: func(string) bool { return true }, Used: gatewaypass.NewUsed(gatewaypass.MaxUsed),
	}
	return d
}

// admit takes the pass of a request, as the real server does.
func (d *desk) admit(w http.ResponseWriter, r *http.Request, act, session string) *gatewaypass.Pass {
	d.mu.Lock()
	defer d.mu.Unlock()
	pass, err := d.verifier.Verify(gatewaypass.Request{
		Authorization: r.Header["Authorization"], Act: act, SessionID: session, Now: float64(time.Now().UnixNano()) / 1e9,
	})
	if err != nil {
		d.t.Errorf("%s %s: %v", r.Method, r.URL.Path, err)
		http.Error(w, "", http.StatusUnauthorized)
		return nil
	}
	d.passes = append(d.passes, pass)
	return pass
}

// say answers with text, before which there may be a status.
func say(w http.ResponseWriter, text string) {
	if status, rest, found := strings.Cut(text, " "); found && len(status) == 3 {
		code := map[string]int{"401": 401, "404": 404, "429": 429, "503": 503, "307": 307}[status]
		w.Header().Set("Location", "/elsewhere")
		w.WriteHeader(code)
		text = rest
	}
	_, _ = w.Write([]byte(text))
}

func (d *desk) opens(sockets ...opened) *desk {
	d.sockets = sockets
	return d
}

func (d *desk) wereOpened() []string {
	d.mu.Lock()
	defer d.mu.Unlock()
	return append([]string(nil), d.sessions...)
}

// status refuses a terminal before the upgrade.
func status(code int) opened {
	return func(_ *testing.T, w http.ResponseWriter, _ *http.Request) { http.Error(w, "{}", code) }
}

// script is a terminal that says some messages, waits until it has heard something, and
// closes; with the code 0 it goes without a word.
type script struct {
	says   []string
	until  string
	code   websocket.StatusCode
	reason string
	heard  func(string) // each message
}

func (s script) open(t *testing.T, w http.ResponseWriter, r *http.Request) {
	socket, err := websocket.Accept(w, r, nil)
	if err != nil {
		t.Error(err)
		return
	}
	defer func() { _ = socket.CloseNow() }()
	ctx, cancel := context.WithTimeout(r.Context(), 20*time.Second)
	defer cancel()
	for _, message := range s.says {
		if socket.Write(ctx, websocket.MessageText, []byte(message)) != nil {
			return
		}
	}
	heard, decoder := "", controlchannel.NewDecoder(controlchannel.DecoderOptions{})
	for !strings.Contains(heard, s.until) {
		_, message, err := socket.Read(ctx)
		if err != nil {
			return
		}
		if s.heard != nil {
			s.heard(string(message))
		}
		events, err := decoder.Feed(string(message))
		if err != nil {
			t.Error(err)
		}
		for _, event := range events {
			heard += event.(controlchannel.DataChunk).Data
		}
	}
	if s.code != 0 {
		_ = socket.Close(s.code, s.reason)
	}
}

func framed(t *testing.T, frame map[string]any) string {
	t.Helper()
	text, err := controlchannel.EncodeControlFrame(frame)
	if err != nil {
		t.Fatal(err)
	}
	return text
}

func frameText(t *testing.T, frame string) string {
	t.Helper()
	var fields map[string]any
	if err := json.Unmarshal([]byte(frame), &fields); err != nil {
		t.Fatal(err)
	}
	return framed(t, fields)
}

func newKeys(t *testing.T) *Keys {
	t.Helper()
	keys, err := CreateKeys(filepath.Join(t.TempDir(), officeID))
	if err != nil {
		t.Fatal(err)
	}
	return keys
}

func newServer(t *testing.T, address string, keys *Keys) *Server {
	t.Helper()
	server, err := NewServer(address, officeID, keys.Pass, "")
	if err != nil {
		t.Fatal(err)
	}
	return server
}
