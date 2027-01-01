//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"bufio"
	"context"
	"errors"
	"io"
	"net"
	"strings"
	"testing"
)

func TestPromptConnectionEnds(t *testing.T) {
	const start = "\x1dP\x00\x00\x00\x01\x00\x50\x00\x01"
	const prompt = start + "?"
	const end = "\x1dE\x00\x00\x00\x01"
	for _, test := range []struct {
		name, wire string
		want       error
	}{
		{"partial marker", "\x1d", io.ErrUnexpectedEOF},
		{"partial header", "\x1dP\x00", io.ErrUnexpectedEOF},
		{"partial label", start, io.ErrUnexpectedEOF},
		{"unknown control", "\x1dX", errControl},
		{"missing prompt", end, errControl},
		{"invalid width", "\x1dP\x00\x00\x00\x01\x00\x00\x00\x00", errControl},
		{"unsafe label", start + "\n", errControl},
		{"overlap", prompt + prompt, errControl},
		{"end of stream", prompt, nil},
	} {
		t.Run(test.name, func(t *testing.T) {
			view := &attachment{promptClient: promptClient{stream: bufio.NewReader(strings.NewReader(test.wire))}}
			output, err := io.ReadAll(view)
			if !errors.Is(err, test.want) {
				t.Fatalf("got %v, want %v", err, test.want)
			}
			if test.want == nil && (view.prompt != nil || !strings.Contains(string(output), "?")) {
				t.Fatal("prompt not drawn and released on EOF")
			}
		})
	}
	a, b := net.Pipe()
	defer func() { _ = a.Close() }()
	_ = b.Close()
	view := &attachment{Conn: a, promptClient: promptClient{stream: bufio.NewReader(strings.NewReader(prompt))}}
	if _, err := view.Read(make([]byte, 80)); err != nil {
		t.Fatal(err)
	}
	if n, err := view.Write([]byte("y")); n != 0 || !errors.Is(err, io.ErrClosedPipe) {
		t.Fatalf("reply on closed pipe: %d, %v", n, err)
	}
}

func TestPromptBusyAndCancellation(t *testing.T) {
	target := newTerminal(-1)
	host := Host{terminal: target}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := host.Prompt(ctx, "Choose?"); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	a, b := net.Pipe()
	defer func() { _ = a.Close(); _ = b.Close() }()
	target.local = &client{conn: a, out: make(chan []byte, 1)}
	target.sequence = ^uint32(0)
	req, err := target.beginPrompt("Choose?")
	if err != nil || req.id != 1 {
		t.Fatal("zero must never identify a prompt")
	}
	var input localInput
	if err = input.feed(t.Context(), target, []byte("not a key")); err != nil {
		t.Fatalf("input reached the disconnected PTY: %v", err)
	}
	if err = input.feed(t.Context(), target, []byte("\x1dK\x00\x00\x00\x01\x02ab")); err == nil {
		t.Fatal("expected only one scalar")
	}
	target.finishPrompt(promptResult{}, true)
	if got := <-req.result; !errors.Is(got.err, net.ErrClosed) {
		t.Fatal("reported success without repaint")
	}
	if _, err = target.beginPrompt("Again?"); !errors.Is(err, net.ErrClosed) {
		t.Fatal("busy client accepted another prompt")
	}
}

func TestAttachmentChangesRetainMostRecent(t *testing.T) {
	target := newTerminal(-1)
	for range cap(target.changes) {
		target.changed(false)
	}
	target.changed(true)
	for i := range cap(target.changes) {
		select {
		case got := <-target.changes:
			if got != (i == cap(target.changes)-1) {
				t.Fatalf("unexpected attachment status at %d", i)
			}
		default:
			t.Fatal("retained too few changes")
		}
	}
}
