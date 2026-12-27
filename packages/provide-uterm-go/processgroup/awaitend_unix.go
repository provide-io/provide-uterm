//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build darwin || linux

package processgroup

import (
	"syscall"
	"unsafe"

	"golang.org/x/sys/unix"
)

// AwaitEnd reports whether the child exited and is still ours to reap.
// Only the caller that owns the wait may rely on the reserved process ID.
func AwaitEnd(child int) bool {
	const byPid = 1    // P_PID
	var info [128]byte // siginfo_t, which is no longer than this
	for {
		_, _, errno := syscall.Syscall6(syscall.SYS_WAITID, byPid, uintptr(child),
			uintptr(unsafe.Pointer(&info)), unix.WEXITED|unix.WNOWAIT, 0, 0)
		if errno != syscall.EINTR {
			return errno == 0
		}
	}
}
