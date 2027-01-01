//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"os"
	"strings"
	"testing"
	"time"
)

func TestWorkerHostPrompt(t *testing.T) {
	path := socket(t)
	ctx, cancel := context.WithTimeout(t.Context(), 8*time.Second)
	defer cancel()
	h, err := Start(ctx, Config{ID: "outside", Socket: path, Argv: []string{"/bin/sh", "-c", "printf 'READY'; read first; printf 'seen-%s' \"$first\"; read last; exit 17"}})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = h.Shutdown(ctx) }()
	if _, ok := h.ExitCode(); ok {
		t.Fatal("premature exit")
	}
	if _, err := h.Prompt(ctx, "Choose?"); !errors.Is(err, ErrNoAttachment) {
		t.Fatal(err)
	}
	c, err := Attach(ctx, path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Close() }()
	_ = c.SetDeadline(time.Now().Add(6 * time.Second))
	if !<-h.AttachmentChanges() {
		t.Fatal("no attach")
	}
	readUntil(t, c, "READY")
	if _, err := h.Prompt(ctx, "\n"); err == nil {
		t.Fatal("invalid prompt")
	}
	ask := func(parent context.Context) chan promptResult {
		done := make(chan promptResult, 1)
		go func() { key, err := h.Prompt(parent, "Choose?"); done <- promptResult{key, err} }()
		readUntil(t, c, "Choose?")
		return done
	}
	answer := ask(ctx)
	if _, err = h.Prompt(ctx, "other"); !errors.Is(err, ErrPromptActive) {
		t.Fatal(err)
	}
	if err = h.Send(ctx, []byte("hidden\n")); err != nil {
		t.Fatal(err)
	}
	for !strings.Contains(h.Snapshot().Screen, "seen-hidden") && ctx.Err() == nil {
		time.Sleep(time.Millisecond)
	}
	for _, p := range []string{"\xc3", "\xa9extra"} {
		if _, err = c.Write([]byte(p)); err != nil {
			t.Fatal(err)
		}
	}
	if got := <-answer; got.err != nil || got.key != "é" {
		t.Fatalf("answer %+v", got)
	}
	if paint := readUntil(t, c, "seen-hidden"); !strings.Contains(paint, "\x1b[2J") {
		t.Fatal("output escaped local prompt")
	}
	answer = ask(ctx)
	for _, p := range []string{"\x1b[200~", "bulk input\n\x1b[20", "1~tail"} {
		if _, err = c.Write([]byte(p)); err != nil {
			t.Fatal(err)
		}
	}
	if got := <-answer; got.err != nil || got.key != "" {
		t.Fatalf("paste %+v", got)
	}
	readUntil(t, c, "seen-hidden")
	short, abort := context.WithCancel(ctx)
	answer = ask(short)
	abort()
	if got := <-answer; !errors.Is(got.err, context.Canceled) {
		t.Fatal(got)
	}
	readUntil(t, c, "seen-hidden")
	answer = ask(ctx)
	_ = c.Close()
	if got := <-answer; !errors.Is(got.err, os.ErrClosed) {
		t.Fatal(got)
	}
	if <-h.AttachmentChanges() {
		t.Fatal("still attached")
	}
	if err = h.Send(ctx, []byte("Q\n")); err != nil {
		t.Fatal(err)
	}
	if h.Wait() == nil {
		t.Fatal("missing exit error")
	}
	if code, ok := h.ExitCode(); !ok || code != 17 {
		t.Fatalf("status %d %v", code, ok)
	}
	if _, ok := <-h.AttachmentChanges(); ok {
		t.Fatal("changes open")
	}
	if strings.Contains(h.Snapshot().Screen, "extra") || strings.Contains(h.Snapshot().Screen, "bulk") {
		t.Fatal("leaked local input")
	}
}

func TestWorkerFullRepaint(t *testing.T) {
	tr := configuredTerminal(-1, Config{RemoteOutput: func(s string) string { return strings.ReplaceAll(s, "private", "safe") }})
	tr.output([]byte("\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[31mprivate\x1b[4;8H"))
	remote := tr.Snapshot()["ansi_repaint"].(string)
	local := string(tr.repaint())
	if strings.Contains(remote, "private") || !strings.Contains(remote, "safe") || !strings.Contains(local, "private") {
		t.Fatal("filter crossed screens")
	}
	for _, data := range []string{remote, local} {
		for _, part := range []string{"\x1b[?1049h", "\x1b[?1000h", "\x1b[?1006h", "\x1b[?25l", "31m", "\x1b[4;8H", "\r\n"} {
			if !strings.Contains(data, part) {
				t.Fatalf("missing %q in %.160q ... %.150q", part, data, data[max(0, len(data)-150):])
			}
		}
	}
}

func TestWorkerDisplayEscaping(t *testing.T) {
	a, b := net.Pipe()
	defer func() { _ = a.Close() }()
	view := &attachment{Conn: a}
	go func() { defer func() { _ = b.Close() }(); _, _ = b.Write(quoteOutput([]byte("a\x1dPz"))) }()
	got, err := io.ReadAll(view)
	if err != nil || !bytes.Equal(got, []byte("a\x1dPz")) {
		t.Fatal(got, err)
	}
}

func TestPromptSplitReply(t *testing.T) {
	tr := newTerminal(-1)
	tr.local = &client{out: make(chan []byte, 3)}
	req, err := tr.beginPrompt("Choose?")
	if err != nil {
		t.Fatal(err)
	}
	var input localInput
	for _, id := range []uint32{req.id + 1, req.id} {
		recordBytes := binary.BigEndian.AppendUint32([]byte{record, 'K'}, id)
		for _, b := range append(recordBytes, 1, 'y') {
			if err = input.feed(t.Context(), tr, []byte{b}); err != nil {
				t.Fatal(err)
			}
		}
		if id != req.id && tr.prompt == nil {
			t.Fatal("stale reply accepted")
		}
	}
	if (<-req.result).key != "y" {
		t.Fatal("lost key")
	}
	if err = input.feed(t.Context(), tr, []byte{record, 'K', 0, 0, 0, 1, 5}); err == nil {
		t.Fatal("oversize key accepted")
	}
}
