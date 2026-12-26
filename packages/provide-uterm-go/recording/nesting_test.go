//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package recording

import (
	"os"
	"strings"
	"testing"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// A line that nests deeper than it may is left out like one that is no JSON.
func TestALineNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		store := NewLocalFileStore(t.TempDir())
		line := `{"event":"read","pad":` + nesting(depth-1) + "}\n"
		if err := os.WriteFile(store.path("s1"), []byte(line), 0o600); err != nil {
			t.Fatal(err)
		}
		if entries, err := store.GetEntries("s1", Query{}); err != nil || (len(entries) == 1) != may {
			t.Errorf("%d deep: %d entries, %v", depth, len(entries), err)
		}
	}
}
