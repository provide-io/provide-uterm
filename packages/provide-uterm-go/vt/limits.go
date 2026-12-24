//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vt

// Caps on state that terminal output can grow. pyte has none; real programs
// stay far below all four, so output within them renders identically.
const (
	// maxSavepoints is the most cursors DECSC keeps; the oldest is dropped.
	maxSavepoints = 1024
	// maxOSCBytes is the most OSC text collected; the rest is discarded up to
	// the terminator.
	maxOSCBytes = 64 * 1024
	// maxCSIParams is the most parameters one control sequence keeps.
	maxCSIParams = 4096
	// maxCombiningBytes is the most combining-mark text on one cell. Each
	// mark renormalizes the cell, so an uncapped pile is also quadratic.
	maxCombiningBytes = 256
)
