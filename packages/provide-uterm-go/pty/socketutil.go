//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"errors"
	"fmt"
	"net"
	"os"
	"strings"
	"syscall"
	"time"
)

// chmodSocket sets a freshly bound socket's mode (os.Chmod). A variable
// only so a test can fail it: on a socket this process just created, the chmod
// cannot be made to fail from outside.
var chmodSocket = os.Chmod

// ValidateSocketPath rejects Unix socket paths that aren't absolute or contain
// null bytes. Port of socket_utils.validate_socket_path.
func ValidateSocketPath(path string) error {
	if strings.ContainsRune(path, '\x00') {
		return fmt.Errorf("socket path contains null byte")
	}
	if !strings.HasPrefix(path, "/") {
		return fmt.Errorf("socket path must be an absolute path")
	}
	return nil
}

// probeTimeout is how long a probe of a socket already at the path may take
// to be answered.
var probeTimeout = 100 * time.Millisecond

// removeStaleSocket removes a socket left at path by a process that died
// without unbinding it (SIGKILL, OOM), which would otherwise fail the next bind
// with EADDRINUSE. Only a stale one goes: a socket whose connect is refused.
// One something still listens on, another session's, stays, and the bind
// fails on it rather than taking its producer away; so does one that does not
// say (a connect refused for another reason, or not answered in time). Lstat
// does not follow a symlink at path, and a regular file, directory or link is
// somebody else's and is left for the bind to fail on. Port of the
// reference's _clear_stale_socket.
func removeStaleSocket(path string) {
	info, err := os.Lstat(path)
	if err != nil || info.Mode()&os.ModeSocket == 0 {
		return
	}
	conn, err := net.DialTimeout("unix", path, probeTimeout)
	if err == nil {
		_ = conn.Close()
		return
	}
	if errors.Is(err, syscall.ECONNREFUSED) {
		_ = os.Remove(path)
	}
}

// newSocket is syscall.Socket, a variable for a test that has none left.
var newSocket = syscall.Socket

// listenWithMode listens on the Unix socket at path so that nobody whom mode
// does not let can ever connect.
//
// The mode is set between bind and listen: until it listens, a socket refuses
// every connection, whatever its permissions. The reference binds under a
// restrictive umask instead, which its one thread can do. Here a directory that
// another goroutine makes at that moment could not be entered, and a child
// started at that moment would keep the umask for life.
func listenWithMode(path string, mode os.FileMode) (net.Listener, error) {
	failed := func(err error) error {
		return &net.OpError{Op: "listen", Net: "unix", Addr: &net.UnixAddr{Name: path, Net: "unix"}, Err: err}
	}
	syscall.ForkLock.RLock()
	fd, err := newSocket(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	if err != nil {
		syscall.ForkLock.RUnlock()
		return nil, failed(os.NewSyscallError("socket", err))
	}
	syscall.CloseOnExec(fd)
	syscall.ForkLock.RUnlock()
	socket := os.NewFile(uintptr(fd), path)
	defer func() { _ = socket.Close() }() // the listener has its own
	if err := syscall.Bind(fd, &syscall.SockaddrUnix{Name: path}); err != nil {
		return nil, failed(os.NewSyscallError("bind", err))
	}
	var ln net.Listener
	err = chmodSocket(path, mode)
	if err == nil {
		err = os.NewSyscallError("listen", syscall.Listen(fd, syscall.SOMAXCONN))
	}
	if err == nil {
		ln, err = net.FileListener(socket)
	}
	if err != nil {
		_ = os.Remove(path)
		return nil, failed(err)
	}
	ln.(*net.UnixListener).SetUnlinkOnClose(true)
	return ln, nil
}
