//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build !unix

package ptychild

import "os/exec"

// leadSession does nothing: sessions are a notion of Unix. No terminal opens here
// either, so no program gets this far.
func leadSession(*exec.Cmd) {}
