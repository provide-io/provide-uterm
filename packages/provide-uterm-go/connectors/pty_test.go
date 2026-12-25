//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"bytes"
	"context"
	"errors"
	"io"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup/processgrouptest"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// TestPTYTransportEcho spawns `cat`, writes a line, and reads it back.
func TestPTYTransportEcho(t *testing.T) {
	ctx := context.Background()
	tr := NewPTYTransport([]string{"cat"})
	if tr.IsConnected() {
		t.Fatal("not connected before Connect")
	}
	// Send/Receive before Connect → ErrNotConnected.
	if err := tr.Send(ctx, []byte("x")); !errors.Is(err, transports.ErrNotConnected) {
		t.Fatalf("Send before connect: %v", err)
	}
	if _, err := tr.Receive(ctx, 4096, 10*time.Millisecond); !errors.Is(err, transports.ErrNotConnected) {
		t.Fatalf("Receive before connect: %v", err)
	}

	if err := tr.Connect(ctx, "", 0, transports.ConnectOptions{Cols: 100, Rows: 40}); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	defer func() { _ = tr.Disconnect(ctx) }()
	if !tr.IsConnected() {
		t.Fatal("connected after Connect")
	}

	if err := tr.Send(ctx, []byte("ping-pty\n")); err != nil {
		t.Fatalf("Send: %v", err)
	}

	// cat echoes the line back (PTY also echoes input); read until we see it.
	var got bytes.Buffer
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) && !bytes.Contains(got.Bytes(), []byte("ping-pty")) {
		data, err := tr.Receive(ctx, 4096, 200*time.Millisecond)
		if err != nil {
			t.Fatalf("Receive: %v", err)
		}
		got.Write(data)
	}
	if !bytes.Contains(got.Bytes(), []byte("ping-pty")) {
		t.Fatalf("never read echoed input, got %q", got.String())
	}
}

// TestTakeRemnantLockedPartial covers the partial-drain arm of takeRemnantLocked
// (remnant larger than maxBytes).
func TestTakeRemnantLockedPartial(t *testing.T) {
	tr := NewPTYTransport([]string{"true"})
	tr.remnant = []byte("abcdef")
	got := tr.takeRemnantLocked(2)
	if string(got) != "ab" {
		t.Fatalf("partial = %q", got)
	}
	if string(tr.remnant) != "cdef" {
		t.Fatalf("left = %q", tr.remnant)
	}
	// maxBytes <= 0 returns the whole remnant.
	got = tr.takeRemnantLocked(0)
	if string(got) != "cdef" || tr.remnant != nil {
		t.Fatalf("maxBytes<=0 got=%q left=%q", got, tr.remnant)
	}
}

// TestPTYTransportRemnant exercises the oversized-message remnant path.
func TestPTYTransportRemnant(t *testing.T) {
	ctx := context.Background()
	tr := NewPTYTransport([]string{"cat"})
	if err := tr.Connect(ctx, "", 0, transports.ConnectOptions{}); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	defer func() { _ = tr.Disconnect(ctx) }()

	if err := tr.Send(ctx, []byte("abcdefghij\n")); err != nil {
		t.Fatalf("Send: %v", err)
	}
	// Read one byte at a time so the transport stashes/serves a remnant.
	var got bytes.Buffer
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) && !bytes.Contains(got.Bytes(), []byte("abcdefghij")) {
		data, err := tr.Receive(ctx, 1, 200*time.Millisecond)
		if err != nil {
			t.Fatalf("Receive: %v", err)
		}
		if len(data) > 1 {
			t.Fatalf("Receive(1) returned %d bytes", len(data))
		}
		got.Write(data)
	}
	if !bytes.Contains(got.Bytes(), []byte("abcdefghij")) {
		t.Fatalf("remnant read failed, got %q", got.String())
	}
}

// TestPTYTransportChildExitClosesConn asserts Receive reports ErrConnectionClosed
// once a short-lived child exits and its output drains.
func TestPTYTransportChildExitClosesConn(t *testing.T) {
	ctx := context.Background()
	tr := NewPTYTransport([]string{"true"}) // exits immediately
	if err := tr.Connect(ctx, "", 0, transports.ConnectOptions{}); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	defer func() { _ = tr.Disconnect(ctx) }()

	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		_, err := tr.Receive(ctx, 4096, 200*time.Millisecond)
		if errors.Is(err, transports.ErrConnectionClosed) {
			var closedErr *transports.TransportClosedError
			if !errors.As(err, &closedErr) || closedErr.Close.Summary() != "remote close child exited" {
				t.Fatalf("close = %v, want remote close child exited", err)
			}
			return // expected
		}
		if err != nil {
			t.Fatalf("unexpected Receive error: %v", err)
		}
	}
	t.Fatal("child exit never surfaced as ErrConnectionClosed")
}

// TestPTYTransportDisconnectIdempotent covers the idempotent Disconnect path.
func TestPTYTransportDisconnectIdempotent(t *testing.T) {
	ctx := context.Background()
	tr := NewPTYTransport(nil)
	// Disconnect before Connect is a no-op.
	if err := tr.Disconnect(ctx); err != nil {
		t.Fatalf("Disconnect before connect: %v", err)
	}
	if err := tr.Connect(ctx, "", 0, transports.ConnectOptions{}); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	if err := tr.Disconnect(ctx); err != nil {
		t.Fatalf("Disconnect: %v", err)
	}
	if err := tr.Disconnect(ctx); err != nil {
		t.Fatalf("Disconnect idempotent: %v", err)
	}
	if tr.IsConnected() {
		t.Fatal("should be disconnected")
	}
}

// macOS gives a program that ends 0.6 s for its output to be read, then may drop
// it, unless somebody else has the terminal open as well.
func TestTheShellsOutputIsNotLostWhileTheReaderIsHeldUp(t *testing.T) {
	master, stop, err := NewPTYTransport([]string{"/bin/echo", "hi"}).spawnCommand(t.Context(), 80, 25)
	if err != nil {
		t.Fatal(err)
	}
	defer stop()
	defer func() { _ = master.Close() }()
	time.Sleep(time.Second)
	if got, _ := io.ReadAll(master); string(got) != "hi\r\n" {
		t.Errorf("read %q", got)
	}
}

// Disconnect ends the shell and whoever its group is forking just then.
func TestPTYTransportDisconnectLeavesNobodyInTheGroup(t *testing.T) {
	ctx := context.Background()
	for range 6 {
		tr := NewPTYTransport([]string{"/bin/sh", "-c", "echo $$.; " + processgrouptest.Forking})
		if err := tr.Connect(ctx, "", 0, transports.ConnectOptions{}); err != nil {
			t.Fatal(err)
		}
		var got []byte
		for deadline := time.Now().Add(10 * time.Second); !bytes.Contains(got, []byte("up")); {
			data, err := tr.Receive(ctx, 4096, 200*time.Millisecond)
			if err != nil || time.Now().After(deadline) {
				t.Fatalf("read %q, %v", got, err)
			}
			got = append(got, data...)
		}
		number, _, _ := strings.Cut(string(got), ".")
		leader, err := strconv.Atoi(number)
		if err != nil {
			t.Fatal(err)
		}
		_ = tr.Disconnect(ctx)
		if processgroup.Alive(leader, time.Now().Add(time.Minute)) {
			t.Error("somebody got away")
		}
		processgroup.KillTheRest(leader)
	}
}
