//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"io"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// TestBridgeShareMidStreamClose drives bridgeShare through a live tunnel that
// closes the socket mid-stream. It exercises the inbound empty-frame skip, the
// inbound write path, and — crucially — the PTY→WS SendData error branch that
// fires when the outbound write races a real closed connection.
func TestBridgeShareMidStreamClose(t *testing.T) {
	f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
		// Wait for the first framed PTY output so streaming is under way.
		if _, _, err := c.Read(ctx); err != nil {
			return
		}
		// An empty inbound frame must be skipped; a non-empty one is written to
		// the PTY. Both are flushed before the close frame.
		_ = c.Write(ctx, websocket.MessageBinary, []byte{})
		_ = c.Write(ctx, websocket.MessageBinary, tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte("inbound"), tunnelclient.FlagData))
		// A normal close: subsequent outbound SendData calls from the still-live
		// PTY (a gentle, never-ending producer) then error, unwinding the bridge.
		_ = c.Close(websocket.StatusNormalClosure, "bye")
	})

	var out bytes.Buffer
	done := make(chan error, 1)
	go func() {
		// A low-rate infinite producer keeps PTY output flowing (so an outbound
		// SendData is attempted after the close) without pegging a CPU like `yes`.
		done <- runShare(context.Background(), shareOptions{
			Server: f.srv.URL, Cmd: []string{"sh", "-c", "while true; do printf x; sleep 0.02; done"},
		}, &out)
	}()

	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("runShare returned %v", err)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("bridgeShare did not unwind after the server closed mid-stream")
	}
}

// A share of a program that says nothing more ends when it is interrupted, and when the
// server closes the connection: nothing that the program does has to come first.
func TestAShareOfAQuietProgramEnds(t *testing.T) {
	for name, closes := range map[string]bool{"interrupted": false, "closed by the server": true} {
		t.Run(name, func(t *testing.T) {
			ctx, interrupt := context.WithCancel(t.Context())
			defer interrupt()
			f := newFakeTunnelServer(t, func(ctx context.Context, c *websocket.Conn) {
				_, _, _ = c.Read(ctx) // its first word, and its last
				if closes {
					_ = c.Close(websocket.StatusNormalClosure, "")
					return
				}
				interrupt()
				_, _, _ = c.Read(ctx)
			})
			done := make(chan error, 1)
			go func() {
				done <- runShare(ctx, shareOptions{Server: f.srv.URL, Cmd: []string{"/bin/sh", "-c", "echo x; exec sleep 60"}}, io.Discard)
			}()
			select {
			case err := <-done:
				if err != nil {
					t.Fatal(err)
				}
			case <-time.After(patience):
				t.Fatal("it goes on")
			}
		})
	}
}
