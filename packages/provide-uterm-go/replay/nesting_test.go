//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package replay

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// A line that nests deeper than it may is one that is no JSON.
func TestALineNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		dir := t.TempDir()
		log := filepath.Join(dir, "log")
		line := `{"event":"read","data":{"screen":"shown"},"pad":` + nesting(depth-1) + "}\n"
		if err := os.WriteFile(log, []byte(line), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := RebuildRawStream(log, filepath.Join(dir, "raw")); (err == nil) != may {
			t.Errorf("%d deep: %v", depth, err)
		}
		var shown strings.Builder
		if err := ReplayLog(log, ReplayOptions{Output: &shown}); err != nil || strings.Contains(shown.String(), "shown") != may {
			t.Errorf("%d deep: %q, %v", depth, shown.String(), err)
		}
	}
}
