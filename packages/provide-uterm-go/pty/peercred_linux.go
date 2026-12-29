//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build linux

package pty

import (
	"net"

	"golang.org/x/sys/unix"
)

// getsockoptUcred is unix.GetsockoptUcred, a variable only so a test can fail
// it: on a connected Unix socket it does not fail.
var getsockoptUcred = unix.GetsockoptUcred

// peerCredentials reads who connected through SO_PEERCRED; false when the socket
// will not say.
func peerCredentials(conn net.Conn) (*unix.Ucred, bool) {
	uc, ok := conn.(*net.UnixConn)
	if !ok {
		return nil, false
	}
	raw, err := uc.SyscallConn()
	if err != nil {
		return nil, false
	}
	var cred *unix.Ucred
	var readErr error
	err = raw.Control(func(fd uintptr) {
		cred, readErr = getsockoptUcred(int(fd), unix.SOL_SOCKET, unix.SO_PEERCRED)
	})
	if err != nil || readErr != nil {
		return nil, false
	}
	return cred, true
}

// peerEUID returns the connecting peer's uid, or false when it is unknown.
func peerEUID(conn net.Conn) (int, bool) {
	cred, ok := peerCredentials(conn)
	if !ok {
		return 0, false
	}
	return int(cred.Uid), true
}

// peerPID returns the connecting producer's pid, or false when it is unknown.
func peerPID(conn net.Conn) (int, bool) {
	cred, ok := peerCredentials(conn)
	if !ok {
		return 0, false
	}
	return int(cred.Pid), true
}
