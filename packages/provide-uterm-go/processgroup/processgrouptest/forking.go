//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package processgrouptest has what the tests of all who end process groups
// share.
package processgrouptest

// Forking is a script whose processes do little else than start the next one and
// exit, so that one kill rarely reaches all. It says "up" once it does.
const Forking = "trap '' HUP; f() { f & }; " +
	"f; f; f; f; f; f; f; f; f; f; f; f; f; f; f; f; echo up; exec sleep 60"
