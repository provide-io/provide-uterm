//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/url"
	"testing"
	"testing/synctest"
	"time"
)

// Each address gets an equal share of the connection budget. Invoke the
// transport dialer directly so the HTTP client's own deadline cannot hide it.
func TestWebSocketDialBudget(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		for _, scheme := range []string{"ws", "wss"} {
			for _, viaProxy := range []bool{false, true} {
				g := NewGuard(answering("127.0.0.1", "127.0.0.2"), nil)
				if viaProxy {
					g.Proxy = &url.URL{Scheme: "http", Host: "proxy.example"}
				}
				attempts := 0
				g.Dial = func(ctx context.Context, _, _ string) (net.Conn, error) {
					attempts++
					end, ok := ctx.Deadline()
					if !ok || time.Until(end) != g.ConnectTimeout/2 {
						t.Errorf("proxy=%t: deadline %v, want half the budget", viaProxy, end)
					}
					return nil, io.ErrClosedPipe
				}
				client, err := g.WebSocketClient(t.Context(), scheme+"://relay.example")
				if err != nil {
					t.Fatal(err)
				}
				dial := client.Transport.(*http.Transport).DialContext
				if _, err := dial(t.Context(), "in-memory", "relay.example"); !errors.Is(err, io.ErrClosedPipe) || attempts != 2 {
					t.Fatalf("proxy=%t: %d attempts, got %v", viaProxy, attempts, err)
				}
			}
		}
	})
}

func TestTunnelReturnsConnectWriteError(t *testing.T) {
	g := &Guard{Proxy: &url.URL{Scheme: "http", Host: "proxy.example"}}
	client, peer := net.Pipe()
	defer func() { _ = client.Close() }()
	_ = peer.Close()
	if err := g.askForTunnel(client, "relay.example"); !errors.Is(err, io.ErrClosedPipe) {
		t.Fatalf("closed proxy: %v", err)
	}
}
