//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

//go:build !darwin && !linux

package processgroup

// AwaitEnd returns at once: how to wait for a child without reaping it is known
// for Linux and macOS only.
func AwaitEnd(int) bool { return false }
