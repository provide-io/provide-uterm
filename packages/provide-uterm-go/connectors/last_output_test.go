//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

const lastWords = "last words"

// onePeer runs serve on the one connection that it accepts.
func onePeer(t *testing.T, serve func(net.Conn)) int {
	t.Helper()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	go func() {
		if conn, err := listener.Accept(); err == nil {
			serve(conn)
		}
	}()
	return listener.Addr().(*net.TCPAddr).Port
}

func telnetPeer(t *testing.T, reset bool) map[string]any {
	return map[string]any{"host": "127.0.0.1", "port": onePeer(t, func(conn net.Conn) {
		_, _ = conn.Write([]byte(lastWords))
		time.Sleep(50 * time.Millisecond)
		if reset {
			_ = conn.(*net.TCPConn).SetLinger(0)
		}
		_ = conn.Close()
	})}
}

func sshPeer(t *testing.T) map[string]any {
	port := onePeer(t, func(conn net.Conn) {
		_, private, _ := ed25519.GenerateKey(rand.Reader)
		signer, _ := ssh.NewSignerFromKey(private)
		cfg := &ssh.ServerConfig{NoClientAuth: true}
		cfg.AddHostKey(signer)
		_, chans, reqs, err := ssh.NewServerConn(conn, cfg)
		if err != nil {
			return
		}
		go ssh.DiscardRequests(reqs)
		for asked := range chans {
			ch, requests, err := asked.Accept()
			if err != nil {
				return
			}
			for req := range requests {
				_ = req.Reply(true, nil)
				if req.Type == "shell" {
					_, _ = ch.Write([]byte(lastWords))
					_ = ch.Close()
				}
			}
		}
	})
	return map[string]any{
		"host": "127.0.0.1", "port": port, "username": "u", "insecure_no_host_check": true,
		"password": "pw", // pragma: allowlist secret
	}
}

func websocketPeer(t *testing.T) map[string]any {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if conn, err := websocket.Accept(w, r, nil); err == nil {
			_ = conn.Write(r.Context(), websocket.MessageText, []byte(lastWords))
			_ = conn.Close(websocket.StatusNormalClosure, "")
		}
	}))
	t.Cleanup(srv.Close)
	return map[string]any{"url": "ws" + strings.TrimPrefix(srv.URL, "http")}
}

// What the other end said last is shown, also when somebody types after it has gone.
func TestTheLastWordsOfOneThatHasGoneAreShown(t *testing.T) {
	for _, peer := range []struct {
		name, kind string
		config     func(*testing.T) map[string]any
	}{
		{"telnet, closed", "telnet", func(t *testing.T) map[string]any { return telnetPeer(t, false) }},
		{"telnet, reset", "telnet", func(t *testing.T) map[string]any { return telnetPeer(t, true) }},
		{"ssh", "ssh", sshPeer},
		{"websocket", "websocket", websocketPeer},
		{"pty", "pty", func(*testing.T) map[string]any {
			return map[string]any{"command": "/bin/sh", "args": []any{"-c", "printf '" + lastWords + "'"}}
		}},
	} {
		for _, typed := range []int{0, 1, 3} {
			t.Run(fmt.Sprintf("%s, typed %d", peer.name, typed), func(t *testing.T) {
				t.Parallel()
				c, err := Build("s", "S", peer.kind, peer.config(t))
				if err == nil {
					err = c.Start(t.Context())
				}
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = c.Stop(t.Context()) }()
				time.Sleep(200 * time.Millisecond)
				for range typed {
					_ = c.HandleInput(t.Context(), "x")
				}
				eventually(t, "end", func() bool { return !c.IsConnected() })
				if got := strings.TrimSpace(c.Snapshot().Screen); got != lastWords {
					t.Errorf("shows %q", got)
				}
			})
		}
	}
}

// goingTransport takes no input, and still holds what the peer said before it went.
type goingTransport struct {
	*fakeTransport
	mu   sync.Mutex
	left []string
	sent bool
}

func (g *goingTransport) Send(context.Context, []byte) error {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.sent = true
	return errors.New("gone")
}

func (g *goingTransport) Receive(context.Context, int, time.Duration) ([]byte, error) {
	time.Sleep(time.Millisecond)
	g.mu.Lock()
	defer g.mu.Unlock()
	if !g.sent {
		return nil, nil
	}
	if len(g.left) == 0 {
		return nil, transports.ErrConnectionClosed
	}
	next := g.left[0]
	g.left = g.left[1:]
	return []byte(next), nil
}

// received is the line of an analysis that says how much there was.
func received(analysis string) string {
	for _, line := range strings.Split(analysis, "\n") {
		if strings.HasPrefix(line, "bytes_received: ") {
			return line
		}
	}
	return ""
}

// TestFailedWritesCorpus replays § failed_writes of the connectors with a peer: what was
// left is handed out, and the session has ended.
func TestFailedWritesCorpus(t *testing.T) {
	for _, kind := range []string{"telnet", "ssh", "ws"} {
		raw, err := os.ReadFile(filepath.Join("../../provide-uterm-ts/testdata", kind+"connector_golden.json"))
		if err != nil {
			t.Fatal(err)
		}
		var corpus struct {
			FailedWrites []struct {
				Name      string
				Left      []string
				Analysis  string
				Connected bool
			} `json:"failed_writes"`
		}
		if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.FailedWrites) == 0 {
			t.Fatalf("%s: %v, %d rows", kind, err, len(corpus.FailedWrites))
		}
		for _, row := range corpus.FailedWrites {
			if kind != "ws" { // bytes, written one character each
				for i, left := range row.Left {
					row.Left[i] = string(controlchannel.ChannelStrToBytes(left))
				}
			}
			going := &goingTransport{fakeTransport: newFakeTransport(), left: slices.Clone(row.Left)}
			c := newTransportConnector("s", "S", kind, nil, "open", func() *termsession.TransportSession {
				return termsession.New(going, func(context.Context) error { return nil }, termsession.Options{})
			})
			if err := c.Start(t.Context()); err != nil {
				t.Fatal(err)
			}
			got := []string{}
			c.Session().AddWatch(func(_ map[string]any, raw []byte) { got = append(got, string(raw)) })
			_ = c.HandleInput(t.Context(), "x")
			<-c.Session().Done()
			if c.IsConnected() != row.Connected || !slices.Equal(got, row.Left) {
				t.Errorf("%s, %s: handed out %q of %q, connected %t", kind, row.Name, got, row.Left, c.IsConnected())
			}
			if counted := received(c.Analysis()); counted != received(row.Analysis) {
				t.Errorf("%s, %s: %s, want %s", kind, row.Name, counted, received(row.Analysis))
			}
			_ = c.Stop(t.Context())
		}
	}
}

// A keystroke that reaches nobody ends no capture session.
func TestTypingIntoACaptureThatIsGoneLeavesItsLastOutput(t *testing.T) {
	c, path := startedCapture(t, "gone", map[string]any{"stdin_socket_path": filepath.Join(t.TempDir(), "absent.sock")})
	start(t, c)
	sendCapture(t, path, lastWords)
	_ = c.HandleInput(t.Context(), "x")
	eventually(t, lastWords, shows(c, lastWords))
	if !c.IsConnected() {
		t.Error("it ended")
	}
}
