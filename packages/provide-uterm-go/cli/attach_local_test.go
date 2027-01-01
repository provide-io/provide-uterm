//go:build unix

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
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/creack/pty"
	"golang.org/x/sys/unix"
	xterm "golang.org/x/term"
)

func TestAttachCLI(t *testing.T) {
	dir, err := os.MkdirTemp("", "ut")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = os.RemoveAll(dir) }()
	path := filepath.Join(dir, "cli")
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = listener.Close() }()
	if err = os.Chmod(path, 0600); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	if err = listener.SetDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() {
		c, e := listener.Accept()
		if e == nil {
			_, e = io.WriteString(c, "\x1b[2Jready")
			_ = c.Close()
		}
		done <- e
	}()
	m, s, err := pty.Open()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close(); _ = s.Close() }()
	before, err := xterm.GetState(int(s.Fd()))
	if err != nil {
		t.Fatal(err)
	}
	root := NewRootCmd()
	root.SetArgs([]string{"attach", "--socket", path})
	root.SetIn(s)
	var actual, diagnostics bytes.Buffer
	root.SetErr(&diagnostics)
	root.SetOut(&actual)
	if err = root.ExecuteContext(ctx); err != nil {
		t.Fatal(err)
	}
	if err = <-done; err != nil || actual.String() != "\x1b[2Jready" || ctx.Err() != nil {
		t.Fatalf("worker output %q, %v", actual.String(), err)
	}
	if diagnostics.String() != "worker disconnected (program ended or viewer fell behind)\n" {
		t.Fatalf("diagnostic: %q", diagnostics.String())
	}
	after, err := xterm.GetState(int(s.Fd()))
	if err != nil || *before != *after {
		t.Fatal("terminal mode not restored")
	}
}

func TestAttachTerminalErrors(t *testing.T) {
	defer func() { rawLocal = xterm.MakeRaw; readLocal = unix.Read; pollLocal = unix.Poll }()
	c, peer := net.Pipe()
	defer func() { _ = c.Close(); _ = peer.Close() }()
	if attachTerminal(t.Context(), c, new(bytes.Buffer), io.Discard, io.Discard) == nil {
		t.Fatal("expected file descriptor")
	}
	m, s, err := pty.Open()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close(); _ = s.Close() }()
	rawLocal = func(int) (*xterm.State, error) { return nil, unix.EPERM }
	if !errors.Is(attachTerminal(t.Context(), c, s, io.Discard, io.Discard), unix.EPERM) {
		t.Fatal("lost raw mode failure")
	}
	pollLocal = func([]unix.PollFd, int) (int, error) {
		pollLocal = func([]unix.PollFd, int) (int, error) { return 0, unix.EBADF }
		return 0, unix.EINTR
	}
	if !errors.Is(copyLocalKeys(t.Context(), c, -1), unix.EBADF) {
		t.Fatal("lost poll failure")
	}
	pollLocal = func([]unix.PollFd, int) (int, error) {
		pollLocal = func([]unix.PollFd, int) (int, error) { return 1, nil }
		return 0, nil
	}
	readLocal = func(int, []byte) (int, error) {
		readLocal = func(_ int, p []byte) (int, error) { p[0] = 'a'; return 1, nil }
		return 0, unix.EAGAIN
	}
	if err = copyLocalKeys(t.Context(), closedWriter{}, -1); !errors.Is(err, net.ErrClosed) {
		t.Fatal("lost write failure")
	}
}

type closedWriter struct{}

func (closedWriter) Write([]byte) (int, error) { return 0, net.ErrClosed }

func TestBusyWorkerDoesNotConsumeKeys(t *testing.T) {
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = r.Close() }()
	if _, err = io.WriteString(w, "pending"); err != nil {
		t.Fatal(err)
	}
	_ = w.Close()
	c, peer := net.Pipe()
	defer func() { _ = c.Close() }()
	_ = peer.Close()
	if err = attachTerminal(t.Context(), c, r, io.Discard, io.Discard); err == nil || err.Error() != "worker is busy or unavailable" {
		t.Fatalf("expected a busy worker, got %v", err)
	}
	rest, err := io.ReadAll(r)
	if err != nil || string(rest) != "pending" {
		t.Fatalf("lost pending keys: %q %v", rest, err)
	}
}

func TestAttachInterruptedBeforePaint(t *testing.T) {
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = r.Close(); _ = w.Close() }()
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	c, peer := net.Pipe()
	defer func() { _ = peer.Close() }()
	if err = attachTerminal(ctx, c, r, io.Discard, io.Discard); err != nil {
		t.Fatal(err)
	}
	c, peer = net.Pipe()
	_ = c.Close()
	_ = peer.Close()
	if err = attachTerminal(t.Context(), c, r, io.Discard, io.Discard); !errors.Is(err, io.ErrClosedPipe) {
		t.Fatal(err)
	}
}

type resizeProbe struct {
	net.Conn
	width, height int
}

func (p *resizeProbe) Resize(w, h int) error { p.width, p.height = w, h; return io.ErrClosedPipe }

func TestAttachDimensions(t *testing.T) {
	client := new(resizeProbe)
	if err := runAttachment(t.Context(), newAttachCmd(), client, 80, 24); !errors.Is(err, io.ErrClosedPipe) || client.width != 80 || client.height != 24 {
		t.Fatal("initial size")
	}
	if err := initialSize(client, nil); err != nil {
		t.Fatal(err)
	}
	m, s, err := pty.Open()
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close(); _ = s.Close() }()
	if err = pty.Setsize(m, &pty.Winsize{Cols: 81, Rows: 31}); err != nil {
		t.Fatal(err)
	}
	signals := make(chan os.Signal, 1)
	signals <- unix.SIGWINCH
	if err = forwardKeys(t.Context(), client, int(s.Fd()), signals); !errors.Is(err, io.ErrClosedPipe) || client.width != 81 || client.height != 31 {
		t.Fatal("signal resize")
	}
}
