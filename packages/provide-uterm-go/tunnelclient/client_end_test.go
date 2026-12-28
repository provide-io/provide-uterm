//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package tunnelclient

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
)

// connected is a client of a server that does what serve says.
func connected(t *testing.T, serve func(context.Context, *websocket.Conn)) *Client {
	t.Helper()
	client := NewClient(wsServer(t, func(ctx context.Context, c *websocket.Conn, _ string) { serve(ctx, c) }), "")
	if err := client.Connect(t.Context()); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = client.Close() })
	return client
}

// A server that takes nothing holds up whoever sends, but nobody who has a limit, and not
// the end.
func TestAServerThatTakesNothing(t *testing.T) {
	over := make(chan struct{})
	defer close(over)
	client := connected(t, func(context.Context, *websocket.Conn) { <-over })
	// Hold the WebSocket writer so the first send owns the client's turn
	// regardless of socket buffer sizes or scheduling.
	current, err := client.current()
	if err != nil {
		t.Fatal(err)
	}
	writer, err := current.Writer(t.Context(), websocket.MessageBinary)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = writer.Close() }()
	sent := make(chan error, 1)
	go func() { sent <- client.SendData(t.Context(), []byte("pending"), ChannelData) }()
	waitFor(t, func() bool { return len(current.writing) == 1 })
	short, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	if err := client.SendEOF(short, ChannelData); !errors.Is(err, context.DeadlineExceeded) {
		t.Errorf("a turn that does not come: %v", err)
	}
	select {
	case err := <-sent:
		t.Fatalf("giving up a turn has ended the connection: %v", err)
	default:
	}
	began := time.Now()
	if err := client.Close(); !errors.Is(err, context.DeadlineExceeded) {
		t.Errorf("a goodbye that nobody hears: %v", err)
	}
	if err := <-sent; err == nil {
		t.Error("it is sent")
	}
	if took := time.Since(began); took > 2*closeTimeout {
		t.Errorf("it took %s", took)
	}
	if err := client.RecvInto(t.Context(), nil); !errors.Is(err, ErrNotConnected) {
		t.Errorf("after the end: %v", err)
	}
}

// Whoever takes what is received may be slow, or take nothing more: the end is noticed.
func TestReceivingForOneThatTakesNothing(t *testing.T) {
	client := connected(t, func(ctx context.Context, peer *websocket.Conn) {
		_ = peer.Write(ctx, websocket.MessageBinary, []byte("one"))
		_ = peer.Write(ctx, websocket.MessageBinary, []byte("two"))
		_ = peer.Close(websocket.StatusGoingAway, "enough")
	})
	to, ended := make(chan []byte), make(chan error, 1)
	go func() { ended <- client.RecvInto(t.Context(), to) }()
	if got := <-to; string(got) != "one" {
		t.Errorf("it got %q", got)
	}
	select {
	case err := <-ended:
		if websocket.CloseStatus(err) != websocket.StatusGoingAway {
			t.Errorf("it ended with %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Error("it goes on")
	}
}

func TestWhoIsAskedToEnd(t *testing.T) {
	if NewTtyProxy().HangUp() {
		t.Error("somebody who types is a program")
	}
	program, err := SpawnPTY([]string{"/bin/sh", "-c", "trap 'echo bye; exit' HUP; echo ready; while :; do sleep 0.05; done"})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = program.Close() }()
	shown := ""
	for buf := make([]byte, 100); ; {
		n, err := program.Read(buf)
		shown += string(buf[:n])
		if err != nil {
			break
		}
		if strings.Contains(shown, "ready") && !strings.Contains(shown, "bye") && !program.HangUp() {
			t.Error("a program is nobody to ask")
		}
	}
	if !strings.Contains(shown, "bye") {
		t.Errorf("it shows %q", shown)
	}
}
