//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import "testing"

// What no row of the corpus has: numbers, a name written twice, and lists inside.
func TestEntryAsShownWritesAsTheReference(t *testing.T) {
	for stored, want := range map[string]string{
		`{"a": 1E3, "b": -0, "share_token": {"x": 1}, "c": [{"share_token": 1.50}, []]}`: `{"a":1000.0,"b":0,"c":[{"share_token":1.5},[]]}`,
		`{"a": 1, "b": 2, "a": null}`: `{"a":null,"b":2}`,
		`null`:                        `null`,
		"{\"a\": \"\u2028\\u007f\"}":  "{\"a\":\"\u2028\x7f\"}",
	} {
		if got := entryAsShown(stored); got != want {
			t.Errorf("%s: %s, want %s", stored, got, want)
		}
	}
}
