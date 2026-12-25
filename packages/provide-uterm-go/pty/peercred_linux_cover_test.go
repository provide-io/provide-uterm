//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build linux

package pty

import (
	"net"
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

// connectedUnixPair returns a connected server-side *net.UnixConn.
func connectedUnixPair(t *testing.T) *net.UnixConn {
	t.Helper()
	path := filepath.Join(t.TempDir(), "p.sock")
	ln, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = ln.Close() })
	client, err := net.Dial("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = client.Close() })
	server, err := ln.Accept()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = server.Close() })
	return server.(*net.UnixConn)
}

// Every way of failing to read the peer's credentials reports "unavailable"
// rather than a uid or a pid: a listener must never authorise on a guess.
func TestPeerCredentialsUnavailable(t *testing.T) {
	closed := connectedUnixPair(t)
	_ = closed.Close()
	pipe, other := net.Pipe()
	t.Cleanup(func() { _, _ = pipe.Close(), other.Close() })
	refuse := func(int, int, int) (*unix.Ucred, error) { return nil, unix.ENOTSOCK }
	for name, row := range map[string]struct {
		conn net.Conn
		read func(int, int, int) (*unix.Ucred, error)
	}{
		"no socket":      {&net.UnixConn{}, getsockoptUcred},
		"a closed one":   {closed, getsockoptUcred},
		"not a socket":   {pipe, getsockoptUcred},
		"a refused read": {connectedUnixPair(t), refuse},
	} {
		t.Run(name, func(t *testing.T) {
			saved := getsockoptUcred
			t.Cleanup(func() { getsockoptUcred = saved })
			getsockoptUcred = row.read
			if uid, ok := peerEUID(row.conn); ok {
				t.Errorf("uid %d", uid)
			}
			if pid, ok := peerPID(row.conn); ok {
				t.Errorf("pid %d", pid)
			}
		})
	}
}

func TestPeerCredentialsAreThoseOfTheConnectingProcess(t *testing.T) {
	conn := connectedUnixPair(t)
	if uid, ok := peerEUID(conn); !ok || uid != os.Geteuid() {
		t.Errorf("uid %d, %t", uid, ok)
	}
	if pid, ok := peerPID(conn); !ok || pid != os.Getpid() {
		t.Errorf("pid %d, %t", pid, ok)
	}
}
