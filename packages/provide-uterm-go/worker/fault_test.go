//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"context"
	"errors"
	"io"
	"net"
	"os"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"golang.org/x/sys/unix"
)

func TestWorkerSetupFailures(t *testing.T) {
	defer func() {
		boundSocket = os.Lstat
		chmodSocket = os.Chmod
		nonblockPTY = unix.SetNonblock
	}()
	path := socket(t)
	cfg := Config{ID: "fixture", Socket: path, Argv: []string{"/bin/cat"}}
	if _, err := Attach(t.Context(), path+"/missing"); err == nil {
		t.Fatal("missing directory")
	}
	if _, err := Attach(t.Context(), path); err == nil {
		t.Fatal("missing socket")
	}
	nonblockPTY = func(int, bool) error { return unix.EBADF }
	if err := Run(t.Context(), cfg); !errors.Is(err, unix.EBADF) {
		t.Fatal(err)
	}
	chmodSocket = func(string, os.FileMode) error { return unix.EACCES }
	if err := Run(t.Context(), cfg); !errors.Is(err, unix.EACCES) {
		t.Fatal(err)
	}
	boundSocket = func(path string) (os.FileInfo, error) { return nil, unix.ENOENT }
	if err := Run(t.Context(), cfg); err == nil {
		t.Fatal("started on missing socket")
	}
}

func TestWorkerHandshakeCancellation(t *testing.T) {
	path := socket(t)
	ln, cleanup, err := listen(path)
	if err != nil {
		t.Fatal(err)
	}
	defer cleanup()
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	// Drive cancellation from the first read, when the dial has definitely
	// finished and the cancellation callback is installed. Accept alone
	// does not guarantee that DialContext has returned on every OS.
	conn, peer := net.Pipe()
	defer func() { _ = peer.Close() }()
	if _, err = handshake(ctx, cancelOnRead{conn, cancel}); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	if _, err = Attach(ctx, path); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	_ = ln.Close()
	failure, stop := context.WithCancelCause(t.Context())
	defer stop(nil)
	newTerminal(-1).accept(failure, ln, stop, &sync.WaitGroup{})
	if !errors.Is(context.Cause(failure), net.ErrClosed) {
		t.Fatal("did not stop on accept failure")
	}
}

func TestWorkerReadFailure(t *testing.T) {
	defer func() { pollPTY = unix.Poll; readPTY = unix.Read }()
	target := newTerminal(-1)
	ctx, cancel := context.WithCancelCause(t.Context())
	defer cancel(nil)
	target.pump(ctx, cancel)
	if !errors.Is(context.Cause(ctx), unix.EBADF) {
		t.Fatal(context.Cause(ctx))
	}
	ctx, cancel = context.WithCancelCause(t.Context())
	defer cancel(nil)
	pollPTY = func([]unix.PollFd, int) (int, error) { return 0, unix.EINTR }
	if err := waitFD(-1, unix.POLLIN); err != nil {
		t.Fatal(err)
	}
	pollPTY = func([]unix.PollFd, int) (int, error) { return 0, unix.EINVAL }
	readPTY = func(int, []byte) (int, error) {
		readPTY = func(int, []byte) (int, error) { return 0, unix.EAGAIN }
		return 0, unix.EINTR
	}
	target.pump(ctx, cancel)
	if !errors.Is(context.Cause(ctx), unix.EINVAL) {
		t.Fatal("poll failure lost")
	}
	target.pump(ctx, cancel)
}

func TestWorkerWriteFailure(t *testing.T) {
	defer func() { pollPTY = unix.Poll; writePTY = unix.Write }()
	target := newTerminal(-1)
	pollPTY = func([]unix.PollFd, int) (int, error) { return 0, unix.EINVAL }
	writePTY = func(int, []byte) (int, error) {
		writePTY = func(int, []byte) (int, error) { return 0, unix.EAGAIN }
		return 0, unix.EINTR
	}
	if err := target.Send(t.Context(), "key"); !errors.Is(err, unix.EINVAL) {
		t.Fatal(err)
	}
	writePTY = func(int, []byte) (int, error) { return 0, nil }
	if err := target.Send(t.Context(), "key"); !errors.Is(err, io.ErrShortWrite) {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	target.send <- struct{}{}
	cancel()
	if err := target.Send(ctx, "key"); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	<-target.send
	ctx, cancel = context.WithCancel(t.Context())
	defer cancel()
	writePTY = func(int, []byte) (int, error) { cancel(); return 1, nil }
	if err := target.Send(ctx, "keys"); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
}

func TestWorkerSlowAttachment(t *testing.T) {
	target := newTerminal(-1)
	a, b := net.Pipe()
	defer func() { _ = b.Close() }()
	target.local = &client{conn: a, out: make(chan []byte)}
	target.output([]byte("terminal"))
	if n, err := b.Read(make([]byte, 1)); err == nil || n != 0 {
		t.Fatal("slow client retained")
	}
	target.local.out = make(chan []byte, 1)
	target.local.out <- []byte("closed")
	target.serve(t.Context(), target.local)
}

// Exercise link setup and teardown without a network. tests/interop/worker.py
// checks the real hub handshake, output and subsequent snapshot requests.
func TestWorkerLinkLifetime(t *testing.T) {
	defer func() { startLink = (*bridge.TermBridge).Start }()
	var attached context.Context
	startLink = func(link *bridge.TermBridge, ctx context.Context) {
		attached = ctx
		link.AttachSession()
		link.Repaint()
	}
	cfg := Config{ID: "demo", Socket: socket(t), Argv: []string{"/usr/bin/true"}, Server: "http://localhost"}
	if err := Run(t.Context(), cfg); err != nil {
		t.Fatal(err)
	}
	if attached == nil || attached.Err() == nil {
		t.Fatal("bridge outlived program")
	}
}

func TestWorkerLostProgram(t *testing.T) {
	target := newTerminal(-1)
	a, b := net.Pipe()
	defer func() { _ = b.Close() }()
	target.local = &client{conn: a, out: make(chan []byte)}
	done := make(chan struct{})
	go func() { target.serve(t.Context(), target.local); close(done) }()
	if _, err := b.Write([]byte("x")); err != nil {
		t.Fatal(err)
	}
	select {
	case <-done:
		if target.local != nil {
			t.Fatal("retained disconnected attachment")
		}
	case <-time.After(3 * time.Second):
		t.Fatal("input after program exit did not detach")
	}
}

func TestWorkerRecoveryFailures(t *testing.T) {
	defer func() {
		openOwnerDir = os.Open
		dialOwner = net.DialTimeout
		claimOwner = os.Rename
		linkOwner = os.Link
	}()
	path := socket(t)
	linkOwner = func(string, string) error { return unix.ENOTSUP }
	if _, _, err := listen(path); !errors.Is(err, unix.ENOTSUP) {
		t.Fatal(err)
	}
	if _, err := os.Lstat(path); !os.IsNotExist(err) {
		t.Fatal("left socket on setup failure")
	}
	ln, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
	if err != nil {
		t.Fatal(err)
	}
	ln.SetUnlinkOnClose(false)
	_ = ln.Close()
	if err = os.Chmod(path, 0600); err != nil {
		t.Fatal(err)
	}
	marker := path + ".uterm-v1-2147483647-0123456789abcdef0123456789abcdef"
	if err = os.Link(path, marker); err != nil {
		t.Fatal(err)
	}
	openOwnerDir = func(string) (*os.File, error) { return nil, unix.EACCES }
	if _, _, err = listen(path); !errors.Is(err, unix.EACCES) {
		t.Fatal(err)
	}
	openOwnerDir = func(string) (*os.File, error) { return os.Open(os.DevNull) }
	if err = recoverSocket(path); err == nil {
		t.Fatal("lost directory read failure")
	}
	openOwnerDir = os.Open
	dialOwner = func(string, string, time.Duration) (net.Conn, error) { return nil, unix.ETIMEDOUT }
	if err = recoverSocket(path); err != nil {
		t.Fatal(err)
	}
	dialOwner = net.DialTimeout
	claimOwner = func(string, string) error { return unix.ENOENT }
	if err = recoverSocket(path); !errors.Is(err, unix.ENOENT) {
		t.Fatal(err)
	}
	if _, err = os.Lstat(path); err != nil {
		t.Fatal("removed socket without a claim")
	}
}

type cancelOnRead struct {
	net.Conn
	cancel context.CancelFunc
}

func (c cancelOnRead) Read(dst []byte) (int, error) { c.cancel(); return c.Conn.Read(dst) }
