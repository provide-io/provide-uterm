//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"bytes"
	"context"
	"errors"
	"github.com/creack/pty/v2"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestHostLifecycle(t *testing.T) {
	path := socket(t)
	ctx, cancel := context.WithTimeout(t.Context(), 8*time.Second)
	defer cancel()
	cfg := Config{ID: "owner", Socket: path, Cols: 88, Rows: 34, Cwd: filepath.Dir(path),
		Env:          map[string]string{"GREET": "demo=a,b", "HOME": "/not-real"},
		Argv:         []string{"/bin/sh", "-c", "printf '%s:%s\\n' \"$GREET\" \"$HOME\"; pwd; read first; printf 'host:%s' \"$first\"; read second; printf 'client:%s' \"$second\"; read end"},
		RemoteOutput: func(s string) string { return strings.ReplaceAll(s, "a", "*") },
	}
	h, err := Start(ctx, cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = h.Shutdown(ctx) }()
	if h.Attached() || h.Snapshot().Cols != 88 || h.Snapshot().Rows != 34 {
		t.Fatal("initial grid or attachment status")
	}
	c, err := Attach(ctx, path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Close() }()
	_ = c.SetDeadline(time.Now().Add(5 * time.Second))
	if got := readUntil(t, c, filepath.Base(cfg.Cwd)); !strings.Contains(got, "demo=a,b:/not-real") || !h.Attached() {
		t.Fatal("overrides or status")
	}
	if err = h.Send(ctx, []byte("sample\n")); err != nil {
		t.Fatal(err)
	}
	readUntil(t, c, "host:sample")
	if err = h.Resize(90, 32); err != nil {
		t.Fatal(err)
	}
	if h.Snapshot().Cols != 90 || !strings.Contains(h.Snapshot().Screen, "host:sample") {
		t.Fatal("host snapshot")
	}
	h.terminal.InStep(func() {
		if s := h.terminal.Snapshot(); s["cols"] != 90 || !strings.Contains(s["screen"].(string), "host:s*mple") {
			t.Fatal("remote snapshot was not filtered")
		}
	})
	if c.Resize(0, 32) == nil {
		t.Fatal("invalid size accepted")
	}
	if err = c.Resize(102, 42); err != nil {
		t.Fatal(err)
	}
	if _, err = c.Write([]byte("again\n")); err != nil {
		t.Fatal(err)
	}
	readUntil(t, c, "client:again")
	if h.Snapshot().Rows != 42 {
		t.Fatal("local resize not applied")
	}
	if err = h.Shutdown(ctx); err != nil {
		t.Fatal(err)
	}
	if h.Attached() || !errors.Is(h.Send(ctx, nil), os.ErrClosed) || !errors.Is(h.Resize(40, 20), os.ErrClosed) {
		t.Fatal("host methods survived shutdown")
	}
}

func TestHostRemoteOutput(t *testing.T) {
	target := configuredTerminal(-1, Config{RemoteOutput: func(s string) string { return strings.ReplaceAll(s, "😀", "SAFE") }})
	var remote bytes.Buffer
	target.AddWatch(func(_ map[string]any, b []byte) { remote.Write(b) })
	target.output([]byte("\xf0\x9f"))
	target.output([]byte("\x98\x80"))
	if remote.String() != "SAFE" || !strings.HasPrefix(target.Snapshot()["screen"].(string), "SAFE") {
		t.Fatal("remote stream or screen differs")
	}
	cfg := Config{ID: "test", Socket: socket(t), Argv: []string{"true"}}
	for _, bad := range []Config{{Cols: 513}, {Rows: 257}, {Cwd: "relative"}, {Env: map[string]string{"5name": "value"}}, {Env: map[string]string{"name": "\x00"}}} {
		bad.ID, bad.Socket, bad.Argv = cfg.ID, cfg.Socket, cfg.Argv
		if bad.Validate() == nil {
			t.Fatal("accepted invalid worker")
		}
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	h := &Host{cancel: func(error) {}, done: make(chan struct{})}
	if !errors.Is(h.Shutdown(ctx), context.Canceled) {
		t.Fatal("shutdown deadline ignored")
	}
	close(h.done)
	h.err = io.EOF
	if !errors.Is(h.Shutdown(t.Context()), io.EOF) {
		t.Fatal("missing exit error")
	}
}

func TestLocalResizeProtocol(t *testing.T) {
	a, b := net.Pipe()
	c := &attachment{Conn: a}
	sent := make(chan error, 1)
	go func() {
		_, err := c.Write([]byte("a\x1db"))
		if err == nil {
			err = c.Resize(100, 50)
		}
		sent <- err
	}()
	_ = b.SetReadDeadline(time.Now().Add(3 * time.Second))
	want := []byte{'a', 29, 29, 'b', 29, 'R', 0, 100, 0, 50}
	actual := make([]byte, len(want))
	if _, err := io.ReadFull(b, actual); err != nil || !bytes.Equal(actual, want) {
		t.Fatalf("wire %v: %v", actual, err)
	}
	if err := <-sent; err != nil {
		t.Fatal(err)
	}
	_ = b.Close()
	_ = c.Close()
	for _, bad := range []byte{'a', 29} {
		if _, err := c.Write([]byte{bad}); err == nil {
			t.Fatal("closed write")
		}
	}
	m, s, err := pty.Open()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close(); _ = s.Close() }()
	terminal := newTerminal(int(m.Fd()))
	var input localInput
	for _, v := range want {
		if err = input.feed(t.Context(), terminal, []byte{v}); err != nil {
			t.Fatal(err)
		}
	}
	if terminal.Snapshot()["cols"] != 100 {
		t.Fatal("split resize lost")
	}
	for _, bad := range [][]byte{{29, 'q'}, {29, 'R', 0, 0, 0, 42}, {29, 29}, {'a'}} {
		var stream localInput
		if stream.feed(t.Context(), newTerminal(-1), bad) == nil {
			t.Fatal("malformed record or closed terminal")
		}
	}
}
