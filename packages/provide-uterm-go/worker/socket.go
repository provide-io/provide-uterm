//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"context"
	"errors"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode/utf8"
)

func owned(info os.FileInfo) bool {
	st, ok := info.Sys().(*syscall.Stat_t)
	return ok && int(st.Uid) == os.Geteuid()
}

func checkPath(path string) error {
	if !filepath.IsAbs(path) || filepath.Clean(path) != path || len(path) > 100 || !utf8.ValidString(path) || strings.IndexByte(path, 0) >= 0 {
		return errors.New("worker: expected a clean absolute socket path of at most 100 UTF-8 bytes")
	}
	info, err := os.Lstat(filepath.Dir(path))
	if err != nil {
		return err
	}
	if !info.IsDir() || info.Mode().Perm()&0077 != 0 || !owned(info) {
		return errors.New("worker: socket directory must be private and owned by the current user")
	}
	return nil
}

// Socket setup can fail after bind. Fault tests replace these calls.
var (
	boundSocket = os.Lstat
	chmodSocket = os.Chmod
)

func listen(path string) (*net.UnixListener, func(), error) {
	if err := recoverSocket(path); err != nil {
		return nil, nil, err
	}
	// The parent is already private. bind atomically rejects an occupied path.
	listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: path, Net: "unix"})
	if err != nil {
		return nil, nil, err
	}
	listener.SetUnlinkOnClose(false)
	original, err := boundSocket(path)
	if err != nil || original.Mode()&os.ModeSocket == 0 || !owned(original) {
		_ = listener.Close()
		return nil, nil, errors.New("worker: cannot identify local socket")
	}
	marker := ownerPath(path)
	cleanup := func() {
		_ = listener.Close()
		removeSame(path, original)
		removeSame(marker, original)
	}
	if err = chmodSocket(path, 0600); err != nil {
		cleanup()
		return nil, nil, err
	}
	if err = linkOwner(path, marker); err != nil {
		cleanup()
		return nil, nil, err
	}
	return listener, cleanup, nil
}

// Attach dials a private local worker and returns its full-duplex byte stream.
// Read emits terminal bytes, including the initial repaint and any local
// prompt. Write consumes the entire input read during a prompt, returning a
// single key to its owner. Keep reading until EOF. Close to detach.
// The context bounds the handshake only. Simultaneous attachments are rejected.
func Attach(ctx context.Context, path string) (Attachment, error) {
	if err := checkPath(path); err != nil {
		return nil, err
	}
	info, err := os.Lstat(path)
	if err != nil {
		return nil, err
	}
	if info.Mode()&os.ModeSocket == 0 || info.Mode().Perm() != 0600 || !owned(info) {
		return nil, errors.New("worker: expected a private socket owned by the current user")
	}
	conn, err := new(net.Dialer).DialContext(ctx, "unix", path)
	if err != nil {
		return nil, err
	}
	return handshake(ctx, conn)
}

func handshake(ctx context.Context, conn net.Conn) (Attachment, error) {
	// Acceptance is indicated by the first byte of the initial ANSI repaint.
	stop := context.AfterFunc(ctx, func() { _ = conn.Close() })
	_ = conn.SetReadDeadline(time.Now().Add(5 * time.Second))
	var first [1]byte
	n, err := conn.Read(first[:])
	if !stop() || err != nil || n != 1 || first[0] != 0x1b {
		_ = conn.Close()
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, errors.New("worker: local attachment busy or unavailable")
	}
	_ = conn.SetReadDeadline(time.Time{})
	return &attachment{Conn: conn, first: true}, nil
}

type attachment struct {
	net.Conn
	read  sync.Mutex
	write sync.Mutex
	first bool
	promptClient
}

func (a *attachment) Read(p []byte) (int, error) {
	a.read.Lock()
	defer a.read.Unlock()
	if len(p) == 0 {
		return 0, nil
	}
	if a.first {
		p[0] = 0x1b
		a.first = false
		return 1, nil
	}
	return a.readOutput(p)
}
