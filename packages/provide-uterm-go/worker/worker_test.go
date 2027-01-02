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
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/creack/pty/v2"
)

func socket(t *testing.T) string {
	t.Helper()
	dir, err := os.MkdirTemp("", "utw")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	return filepath.Join(dir, "s")
}

func TestWorkerValidation(t *testing.T) {
	path := socket(t)
	for _, cfg := range []Config{
		{ID: "x", Socket: path}, {ID: "x", Socket: path, Argv: []string{""}},
		{ID: "x", Socket: path, Argv: []string{"true", "\x00"}},
		{ID: "x", Socket: path, Argv: []string{"true"}, Token: "secret"},
		{ID: "x", Socket: path, Argv: []string{"true"}, Server: "file:///"},
		{ID: "x", Socket: path, Argv: []string{"true"}, Server: "http://user@localhost"},
		{ID: "x", Socket: path, Argv: []string{"true"}, Server: "https://localhost", Token: "\n"},
	} {
		if cfg.Validate() == nil {
			t.Error("accepted invalid worker")
		}
	}
	cfg := Config{ID: "a_b.c-0", Socket: path, Argv: []string{"true"}}
	if err := cfg.Validate(); err != nil {
		t.Fatal(err)
	}
	large := append([]string{"prog"}, make([]string, 4095)...)
	large[1] = strings.Repeat("x", 131071)
	cfg.Argv = large
	if err := cfg.Validate(); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{append(large, "extra"), {"prog", large[1] + "x"}, {"prog", "\xff"}} {
		bad := cfg
		bad.Argv = args
		if bad.Validate() == nil {
			t.Fatal("accepted invalid program arguments")
		}
	}
	cfg.Argv = []string{"true"}
	for _, id := range []string{"", "-test", "a/b", "ñ", strings.Repeat("a", 65)} {
		bad := cfg
		bad.ID = id
		if bad.Validate() == nil {
			t.Errorf("accepted %q", id)
		}
	}
	for _, name := range []string{"relative", "/tmp/../x", path + "\x00", path + strings.Repeat("b", 100), path + "\xff"} {
		bad := cfg
		bad.Socket = name
		if bad.Validate() == nil {
			t.Errorf("accepted %q", name)
		}
	}
	if err := os.WriteFile(path, []byte("mine"), 0600); err != nil {
		t.Fatal(err)
	}
	if Run(t.Context(), cfg) == nil {
		t.Fatal("replaced existing file")
	}
	if data, _ := os.ReadFile(path); string(data) != "mine" {
		t.Fatal("removed existing file")
	}
	if _, err := Attach(t.Context(), path); err == nil {
		t.Fatal("attached to a file")
	}
	dir := filepath.Dir(path)
	if err := os.Symlink(dir, dir+"/link"); err != nil {
		t.Fatal(err)
	}
	if _, err := Attach(t.Context(), dir+"/link/s"); err == nil {
		t.Fatal("accepted symlink")
	}
	if err := os.Chmod(dir, 0755); err != nil {
		t.Fatal(err)
	}
	if cfg.Validate() == nil {
		t.Fatal("accepted public parent")
	}
}

func connect(t *testing.T, path string) net.Conn {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	for {
		c, err := Attach(ctx, path)
		if err == nil {
			t.Cleanup(func() { _ = c.Close() })
			if err = c.SetDeadline(time.Now().Add(5 * time.Second)); err != nil {
				t.Fatal(err)
			}
			return c
		}
		if ctx.Err() != nil {
			t.Fatal(err)
		}
		time.Sleep(time.Millisecond * 5)
	}
}

func readUntil(t *testing.T, c net.Conn, want string) string {
	t.Helper()
	var total bytes.Buffer
	var chunk [4096]byte
	for total.Len() < 65536 {
		n, err := c.Read(chunk[:])
		total.Write(chunk[:n])
		if strings.Contains(total.String(), want) {
			return total.String()
		}
		if err != nil {
			t.Fatalf("waiting for %q: %v (%q)", want, err, total.String())
		}
	}
	t.Fatal("too much output")
	return ""
}

func TestWorkerDetach(t *testing.T) {
	path := socket(t)
	ctx, cancel := context.WithTimeout(t.Context(), 12*time.Second)
	defer cancel()
	done := make(chan error, 1)
	go func() {
		done <- Run(ctx, Config{ID: "id", Socket: path, Argv: []string{"/bin/sh", "-c",
			"printf '\\n%s' \"$1\"; read first; printf 'saved:%s' \"$first\"; read second; printf 'bye:%s' \"$second\"", "worker", "ready*$"}})
	}()
	c := connect(t, path)
	if n, err := c.Read(nil); n != 0 || err != nil {
		t.Fatal("empty read consumed part of the repaint")
	}
	if got := readUntil(t, c, "ready*$"); !strings.HasPrefix(got, "\x1b[2J") || !strings.Contains(got, "\r\n") {
		t.Fatalf("bad repaint %q", got)
	}
	if other, err := Attach(ctx, path); err == nil {
		_ = other.Close()
		t.Fatal("second client accepted")
	}
	if _, err := io.WriteString(c, "one\n"); err != nil {
		t.Fatal(err)
	}
	readUntil(t, c, "saved:one")
	_ = c.Close()
	again := connect(t, path)
	readUntil(t, again, "saved:one")
	if _, err := io.WriteString(again, "two\n"); err != nil {
		t.Fatal(err)
	}
	readUntil(t, again, "bye:two")
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if _, err := os.Lstat(path); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("socket remained")
	}
}

func TestWorkerCancel(t *testing.T) {
	path := socket(t)
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() { done <- Run(ctx, Config{ID: "one", Socket: path, Argv: []string{"/bin/cat"}}) }()
	c := connect(t, path)
	if err := os.Chmod(path, 0700); err != nil {
		t.Fatal(err)
	}
	if _, err := Attach(ctx, path); err == nil {
		t.Fatal("accepted socket mode")
	}
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("replacement"), 0600); err != nil {
		t.Fatal(err)
	}
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("worker still running")
	}
	if data, _ := os.ReadFile(path); string(data) != "replacement" {
		t.Fatal("removed replacement")
	}
	if _, err := io.Copy(io.Discard, c); err != nil {
		t.Fatal(err)
	}
}

func TestWorkerSnapshot(t *testing.T) {
	target := newTerminal(-1)
	var got bytes.Buffer
	target.AddWatch(func(_ map[string]any, b []byte) { got.Write(b) })
	target.output([]byte("old\x1b[2J\x1b[H\xf0\x9f"))
	target.output([]byte("\x98\x80"))
	target.output(nil)
	target.InStep(func() {
		snap := target.Session().Snapshot()
		if !strings.HasPrefix(snap["screen"].(string), "😀") || snap["rows"] != 24 || snap["cols"] != 80 || got.String() != "old\x1b[2J\x1b[H😀" {
			t.Fatal("split output or snapshot mismatch")
		}
	})
	if target.SetHijacked(t.Context(), true) != nil || target.RequestStep(t.Context()) != nil {
		t.Fatal("unexpected automation error")
	}
	if target.Send(t.Context(), "x") == nil {
		t.Fatal("sent without a program")
	}
}

func TestWorkerStartup(t *testing.T) {
	cfg := Config{ID: "id", Socket: socket(t), Argv: []string{"/does-not-exist"}}
	if err := Run(t.Context(), cfg); err == nil {
		t.Fatal("started missing program")
	}
	if _, err := os.Lstat(cfg.Socket); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("socket remained")
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if !errors.Is(Run(ctx, cfg), context.Canceled) {
		t.Fatal("did not honor cancellation")
	}
	if Run(t.Context(), Config{}) == nil {
		t.Fatal("accepted missing configuration")
	}
	for _, server := range []string{"ws://localhost:1234", "wss://localhost", "https://[::1]:8443/path", "http://localhost"} {
		if !validServer(server) {
			t.Fatal(server)
		}
	}
	for _, server := range []string{"ws://localhost:0", "ws://", "https://localhost:65536", "invalid", "http://example.com?a=1", "wss://localhost#x"} {
		if validServer(server) {
			t.Fatal(server)
		}
	}
}

func TestWorkerResize(t *testing.T) {
	m, s, err := pty.Open()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close(); _ = s.Close() }()
	target := newTerminal(int(m.Fd()))
	for _, dims := range [][2]int{{0, 24}, {80, -1}, {513, 24}, {80, 257}} {
		if target.SetSize(t.Context(), dims[0], dims[1]) == nil {
			t.Fatal("accepted invalid size")
		}
	}
	if err = target.SetSize(t.Context(), 123, 45); err != nil {
		t.Fatal(err)
	}
	rows, cols, err := pty.Getsize(s)
	snap := target.Snapshot()
	if err != nil || rows != 45 || cols != 123 || snap["cols"] != 123 || snap["rows"] != 45 {
		t.Fatalf("PTY %d x %d mismatch, %v", cols, rows, err)
	}
	if newTerminal(-1).SetSize(t.Context(), 80, 24) == nil {
		t.Fatal("ignored resize error")
	}
}

func TestWorkerSocketOwnership(t *testing.T) {
	path := socket(t)
	ln, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	ln.SetUnlinkOnClose(false)
	defer func() { _ = ln.Close() }()
	if err = os.Chmod(path, 0600); err != nil {
		t.Fatal(err)
	}
	collide := func() {
		t.Helper()
		if _, cleanup, e := listen(path); e == nil {
			cleanup()
			t.Fatal("overwrote another socket")
		}
	}
	collide()
	marker := path + ".uterm-v1-2147483647-" + strings.Repeat("a", 32)
	if err = os.Link(path, marker); err != nil {
		t.Fatal(err)
	}
	collide() // marker, but still accepting connections
	_ = ln.Close()
	live := ownerPath(path)
	if err = os.Rename(marker, live); err != nil {
		t.Fatal(err)
	}
	collide() // owner PID still present
	if err = os.Rename(live, marker); err != nil {
		t.Fatal(err)
	}
	if err = os.Link(path, path+".u"); err != nil {
		t.Fatal(err)
	}
	_, cleanup, err := listen(path)
	if err != nil {
		t.Fatal(err)
	}
	cleanup()
	for _, name := range []string{path, path + ".u", marker} {
		if _, err := os.Lstat(name); !errors.Is(err, os.ErrNotExist) {
			t.Fatal("left worker socket")
		}
	}
}
