//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build unix

package processgroup

import "syscall"

// Signal sends sig to the group that leader leads, or led. It refuses the groups
// that must never be signalled: that of the first process (kill(-1) reaches every
// process) and this process's own.
func Signal(leader int, sig syscall.Signal) error {
	if leader <= 1 || leader == syscall.Getpgrp() {
		return syscall.EPERM
	}
	return syscall.Kill(-leader, sig)
}
