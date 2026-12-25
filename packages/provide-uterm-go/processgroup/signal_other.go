//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build !unix

package processgroup

import (
	"errors"
	"syscall"
)

// Signal is there on Unix only: process groups are a notion of it.
func Signal(int, syscall.Signal) error {
	return errors.New("process-group signalling is only supported on unix")
}
