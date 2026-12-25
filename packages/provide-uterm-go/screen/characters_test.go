//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package screen

import "testing"

func TestFirstAndLastChars(t *testing.T) {
	for _, c := range []struct {
		text        string
		n           int
		first, last string
	}{
		{"", 2, "", ""},
		{"ab", 2, "ab", "ab"},
		{"abc", 2, "ab", "bc"},
		{"abc", 0, "", ""},
		{"éß漢", 3, "éß漢", "éß漢"},
		{"éß漢", 2, "éß", "ß漢"},
		{"a漢b", 2, "a漢", "漢b"},
	} {
		if got := FirstChars(c.text, c.n); got != c.first {
			t.Errorf("FirstChars(%q, %d) = %q", c.text, c.n, got)
		}
		if got := LastChars(c.text, c.n); got != c.last {
			t.Errorf("LastChars(%q, %d) = %q", c.text, c.n, got)
		}
	}
}
