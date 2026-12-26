//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync"
	"testing"

	"github.com/coder/websocket"

	uptty "github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// loginRelay is another server: it makes a tunnel when asked for one, and keeps what it
// is shown through it.
type loginRelay struct {
	*httptest.Server

	mu     sync.Mutex
	asked  []string // the ids of the sessions
	shown  string
	tunnel *websocket.Conn
	ended  bool
}

func newLoginRelay(t *testing.T) *loginRelay {
	t.Helper()
	relay := &loginRelay{}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /api/pam-events", func(http.ResponseWriter, *http.Request) {})
	mux.HandleFunc("POST /api/tunnels", func(w http.ResponseWriter, r *http.Request) {
		var wanted struct {
			SessionID string `json:"session_id"`
		}
		_ = json.NewDecoder(r.Body).Decode(&wanted)
		relay.mu.Lock()
		relay.asked = append(relay.asked, wanted.SessionID)
		relay.mu.Unlock()
		_ = json.NewEncoder(w).Encode(map[string]string{
			"worker_token": "t0ken", "ws_endpoint": "ws" + strings.TrimPrefix(relay.URL, "http") + "/tunnel",
		})
	})
	mux.HandleFunc("GET /tunnel", relay.serveTunnel)
	relay.Server = httptest.NewServer(mux)
	t.Cleanup(relay.Close)
	return relay
}

func (r *loginRelay) serveTunnel(w http.ResponseWriter, req *http.Request) {
	conn, err := websocket.Accept(w, req, nil)
	if err != nil {
		return
	}
	r.mu.Lock()
	r.tunnel = conn
	r.mu.Unlock()
	for {
		_, raw, err := conn.Read(req.Context())
		r.mu.Lock()
		if err != nil {
			r.ended = true
			r.mu.Unlock()
			return
		}
		if frame, err := tunnelclient.DecodeFrame(raw); err == nil && frame.Channel == tunnelclient.ChannelData {
			r.shown += string(frame.Payload)
		}
		r.mu.Unlock()
	}
}

func (r *loginRelay) sees(text string) func() bool {
	return func() bool {
		r.mu.Lock()
		defer r.mu.Unlock()
		return strings.Contains(r.shown, text)
	}
}

func (r *loginRelay) types(t *testing.T, text string) {
	t.Helper()
	frame := tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte(text), tunnelclient.FlagData)
	if err := r.tunnel.Write(t.Context(), websocket.MessageBinary, frame); err != nil {
		t.Fatal(err)
	}
}

// tellPam sends an event as the PAM module does.
func tellPam(t *testing.T, socket string, event map[string]any) {
	t.Helper()
	line, err := json.Marshal(event)
	if err != nil {
		t.Fatal(err)
	}
	// The socket's file is there a moment before somebody listens on it.
	var conn net.Conn
	waitFor(t, "a listener on "+socket, func() bool {
		conn, err = net.Dial("unix", socket)
		return err == nil
	})
	defer func() { _ = conn.Close() }()
	if _, err := conn.Write(append(line, '\n')); err != nil {
		t.Fatal(err)
	}
}

// servedWithPam is the packaged server, whose logins relay is shown.
func servedWithPam(t *testing.T, relay *loginRelay, pam serverconfig.PamConfig) *serverBundle {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	cfg := buildFailureConfig()
	cfg.Server.PublicBaseURL = "http://" + ln.Addr().String()
	token := "tok"
	pam.RelayURL, pam.RelayToken = &relay.URL, &token
	cfg.Pam = pam
	ctx, cancel := context.WithCancel(context.Background())
	bundle, err := buildServerFromConfig(ctx, cfg, "")
	if err != nil {
		cancel()
		t.Fatal(err)
	}
	served := make(chan struct{})
	go func() {
		defer close(served)
		_ = bundle.srv.Serve(ctx, ln)
	}()
	t.Cleanup(func() {
		cancel()
		<-served
		_ = bundle.shutdown()
	})
	return bundle
}

// A captured login is seen on the relay as it is here, from its first line on, and is only
// seen there.
func TestACapturedLoginIsSeenOnTheRelay(t *testing.T) {
	relay := newLoginRelay(t)
	dir := shortCaptureDir(t)
	notify, capture := dir+"/notify.sock", dir+"/capture.sock"
	bundle := servedWithPam(t, relay, serverconfig.PamConfig{
		NotifySocket: &notify, CaptureSocketDir: &dir, Mode: "capture",
	})
	login := map[string]any{"username": "ada", "tty": "/dev/pts/7", "pid": 1, "mode": "capture", "capture_socket": capture}
	waitFor(t, "the notify socket", func() bool { return fileThere(notify) })

	login["event"] = "open"
	tellPam(t, notify, login)
	waitFor(t, "the capture socket", func() bool { return fileThere(capture) })
	writeCaptureFrame(t, capture, uptty.ChannelStdout, "first line\r\n")
	waitFor(t, "the first line", relay.sees("first line"))
	relay.types(t, "nobody gets this\n")
	writeCaptureFrame(t, capture, uptty.ChannelStdout, "second line\r\n")
	waitFor(t, "the second line", relay.sees("second line"))

	relay.mu.Lock()
	session, shown := relay.asked[0], relay.shown
	relay.mu.Unlock()
	// The screen that was asked for on joining is drawn over what had come meanwhile.
	drawn := shown[max(0, strings.LastIndex(shown, "\x1b[2J")):]
	if strings.Count(drawn, "first line") != 1 {
		t.Errorf("the first line is there more than once: %q", shown)
	}
	if screen, err := bundle.hub.GetLastSnapshot(t.Context(), session, nil); err != nil || screen == nil {
		t.Errorf("the session here has no screen: %v", err)
	}

	login["event"] = "close"
	tellPam(t, notify, login)
	waitFor(t, "the end of the tunnel", func() bool {
		relay.mu.Lock()
		defer relay.mu.Unlock()
		return relay.ended
	})
	waitFor(t, "the end of the session", func() bool {
		_, there := bundle.registry.GetDefinition(t.Context(), session)
		return !there
	})
}

func fileThere(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}
