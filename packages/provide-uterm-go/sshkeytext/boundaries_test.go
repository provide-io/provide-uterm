//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshkeytext

import "testing"

func TestLengthPrefixWithNoPayload(t *testing.T) {
	fields, ok := stringsIn([]byte{0, 0, 0, 0})
	if !ok || len(fields) != 1 || len(fields[0]) != 0 {
		t.Fatal("zero length is a complete string")
	}
}
