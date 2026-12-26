//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// TestRunTunnelNilContext covers the nil-context guard: runTunnel defaults to
// context.Background() before registering, which then fails against a dead server.
func TestRunTunnelNilContext(t *testing.T) {
	dead := freePort(t) // freePort closes the listener, so the port is refused
	//nolint:staticcheck // deliberately passing a nil context to exercise the guard
	err := runTunnel(nil, tunnelOptions{Server: fmt.Sprintf("http://127.0.0.1:%d", dead), Port: 1}, &bytes.Buffer{})
	if err == nil {
		t.Fatal("registration against a dead server should error")
	}
}

// TestServeTunnelAcceptError covers serveTunnel's non-cancel Accept-error return:
// a pre-closed listener makes Accept fail while the context is still live.
func TestServeTunnelAcceptError(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	_ = ln.Close()
	client := tunnelclient.NewClient("ws://127.0.0.1:1/tunnel", "")
	if err := serveTunnel(context.Background(), ln, client); err == nil {
		t.Fatal("accept on a closed listener should surface an error")
	}
}

// TestRunTunnelConnectError covers the client.Connect failure branch: the server
// advertises a ws_endpoint that points at a refused port.
func TestRunTunnelConnectError(t *testing.T) {
	dead := freePort(t)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"tunnel_id":   "tid",
			"ws_endpoint": fmt.Sprintf("ws://127.0.0.1:%d/tunnel", dead),
		})
	}))
	defer srv.Close()
	err := runTunnel(context.Background(), tunnelOptions{Server: srv.URL, Port: freePort(t)}, &bytes.Buffer{})
	if err == nil || !strings.Contains(err.Error(), "connect") {
		t.Fatalf("expected tunnel connect error, got %v", err)
	}
}

// TestRunTunnelLocalPortInUse covers the net.Listen failure branch: the tunnel
// connects successfully but the local port is already bound.
func TestRunTunnelLocalPortInUse(t *testing.T) {
	busy, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	defer busy.Close() //nolint:errcheck // test cleanup
	port := busy.Addr().(*net.TCPAddr).Port

	f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
		for {
			if _, _, rerr := c.Read(ctx); rerr != nil {
				return
			}
		}
	})
	err = runTunnel(context.Background(), tunnelOptions{Server: f.srv.URL, Port: port}, &bytes.Buffer{})
	if err == nil {
		t.Fatal("binding an in-use local port should fail")
	}
}
