//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

func TestSayHowLong(t *testing.T) {
	for _, ends := range []any{nil, true, "1735689600", 1e300, -1e300} {
		var out bytes.Buffer
		if sayHowLong(&out, tunnelInfo{ExpiresAt: ends}); out.Len() != 0 {
			t.Errorf("%v: %q", ends, &out)
		}
	}
	var out bytes.Buffer
	sayHowLong(&out, tunnelInfo{ExpiresAt: 1735689600.5})
	want := "  Whoever opens a link may stay until " + time.Unix(1735689600, 0).Format("2006-01-02 15:04 MST") + ".\n"
	if out.String() != want {
		t.Errorf("%q, want %q", &out, want)
	}
}

func TestWhyATunnelHasEnded(t *testing.T) {
	for want, err := range map[string]error{
		"the server has ended the tunnel":             errors.New("the connection is reset"),
		"the server has ended the tunnel: revoked[2J": websocket.CloseError{Code: 4410, Reason: " revoked\x1b[2J\u202e\n"},
	} {
		if got := endedByServer(err); got.Error() != want {
			t.Errorf("%q, want %q", got, want)
		}
	}
}

// opensTunnel are the commands that open one.
var opensTunnel = map[string]func(ctx context.Context, server string, out io.Writer) error{
	"share": func(ctx context.Context, server string, out io.Writer) error {
		return runShare(ctx, shareOptions{Server: server, Cmd: []string{"/bin/sh", "-c", "echo x; exec sleep 60"}}, out)
	},
	"tunnel": func(ctx context.Context, server string, out io.Writer) error {
		return runTunnel(ctx, tunnelOptions{Server: server}, out)
	},
	"inspect": func(ctx context.Context, server string, out io.Writer) error {
		return runInspect(ctx, inspectOptions{Server: server, Port: 1}, out, io.Discard)
	},
}

// Each command says why the server opens no tunnel for it.
func TestCommandsSayWhyTheirTunnelIsNotOpened(t *testing.T) {
	for name, run := range opensTunnel {
		for body, want := range map[string]string{
			`{"detail": " not\u001b[2J for you\n"}`: "not[2J for you",
			`{"detail": ["a", "b"]}`:                "HTTP 403",
			`{"Detail": "x"}`:                       "HTTP 403",
			`[]`:                                    "HTTP 403",
			``:                                      "HTTP 403",
			`{"detail": "` + strings.Repeat("x", 4096) + `"}`: "HTTP 403",
		} {
			srv := refusingServer(t, body)
			if err := run(t.Context(), srv, io.Discard); err == nil || err.Error() != "the server does not open the tunnel: "+want {
				t.Errorf("%s, told %.40s: %v", name, body, err)
			}
		}
	}
}

// refusingServer makes tunnels and answers whoever opens one with 403 and body.
func refusingServer(t *testing.T, body string) string {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			_, _ = io.WriteString(w, `{"ws_endpoint": "/tunnel/t"}`)
			return
		}
		w.WriteHeader(http.StatusForbidden)
		_, _ = io.WriteString(w, body)
	}))
	t.Cleanup(srv.Close)
	return srv.URL
}

// Each command ends with an error when the server has ended its tunnel, and says why.
func TestCommandsEndWithTheTunnel(t *testing.T) {
	for name, run := range opensTunnel {
		t.Run(name, func(t *testing.T) {
			f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
				_, _, _ = c.Read(ctx)
				_ = c.Close(4410, "tunnel")
			})
			done := make(chan error, 1)
			go func() { done <- run(t.Context(), f.srv.URL, io.Discard) }()
			select {
			case err := <-done:
				if err == nil || err.Error() != "the server has ended the tunnel: tunnel" {
					t.Errorf("it ends with %v", err)
				}
			case <-time.After(patience):
				t.Error("it goes on")
			}
		})
	}
}

// A share that is stopped, and one whose program ends, tell the far end so.
func TestAShareSaysThatItIsOver(t *testing.T) {
	for name, program := range map[string]string{"interrupted": "echo x; exec sleep 60", "its program ends": "echo x"} {
		t.Run(name, func(t *testing.T) {
			ctx, interrupt := context.WithCancel(t.Context())
			defer interrupt()
			heard := make(chan tunnelclient.Frame, 10)
			f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
				defer close(heard)
				for {
					_, message, err := c.Read(ctx)
					if err != nil {
						return
					}
					frame, _ := tunnelclient.DecodeFrame(message)
					heard <- frame
				}
			})
			done := make(chan error, 1)
			go func() {
				done <- runShare(ctx, shareOptions{Server: f.srv.URL, Cmd: []string{"/bin/sh", "-c", program}}, io.Discard)
			}()
			said := ""
			for frame := range heard {
				if frame.IsEOF() {
					said += "|"
					continue
				}
				if said += string(frame.Payload); name == "interrupted" {
					interrupt()
				}
			}
			if strings.TrimSpace(strings.ReplaceAll(said, "\r\n", "")) != "x|" {
				t.Errorf("heard %q", said)
			}
			if err := <-done; err != nil {
				t.Error(err)
			}
		})
	}
}

// A tunnel serves one connection after the other.
func TestATunnelServesMoreThanOneConnection(t *testing.T) {
	f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
		for {
			_, message, err := c.Read(ctx)
			if err != nil {
				return
			}
			_ = c.Write(ctx, websocket.MessageBinary, message) // an echo, of the end too
		}
	})
	client := tunnelclient.NewClient("ws"+strings.TrimPrefix(f.srv.URL, "http")+"/tunnel", "")
	ctx, stop := context.WithCancel(t.Context())
	defer stop()
	if err := client.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = client.Close() }()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	served := make(chan error, 1)
	go func() { served <- serveTunnel(ctx, ln, client) }()
	for _, word := range []string{"one", "two"} {
		conn, err := net.Dial("tcp", ln.Addr().String())
		if err != nil {
			t.Fatal(err)
		}
		_ = conn.SetDeadline(time.Now().Add(patience))
		_, _ = conn.Write([]byte(word))
		_ = conn.(*net.TCPConn).CloseWrite()
		if got, err := io.ReadAll(conn); string(got) != word || err != nil {
			t.Errorf("%q, %v", got, err)
		}
		_ = conn.Close()
	}
	stop()
	if err := <-served; err != nil {
		t.Errorf("it ends with %v", err)
	}
}

// talker is a program that never stops talking.
type talker struct{ heard atomic.Int64 }

func (p *talker) Read(b []byte) (int, error)  { p.heard.Add(1); return copy(b, "x"), nil }
func (p *talker) Write(b []byte) (int, error) { return len(b), nil }
func (p *talker) HangUp() bool                { return true }
func (p *talker) Close() error                { return nil }

// Nobody listens to a program once the tunnel has ended.
func TestAProgramIsNotReadWithoutATunnel(t *testing.T) {
	program := &talker{}
	if err := bridgeShare(t.Context(), tunnelclient.NewClient("ws://127.0.0.1:1/tunnel", ""), program); err == nil {
		t.Error("it says nothing of the end")
	}
	for end := time.Now().Add(patience); ; {
		before := program.heard.Load()
		if time.Sleep(20 * time.Millisecond); before > 0 && program.heard.Load() == before {
			return
		}
		if time.Now().After(end) {
			t.Fatal("it is still read")
		}
	}
}
