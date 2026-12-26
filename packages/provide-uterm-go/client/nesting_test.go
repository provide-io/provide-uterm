//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package client

import (
	"strings"
	"testing"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

func TestAnAnswerNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		read := decodeBody([]byte(`{"pad":` + nesting(depth-1) + `}`)).(map[string]any)
		if _, raw := read["raw"].(string); raw == may {
			t.Errorf("%d deep: taken as text: %v", depth, raw)
		}
	}
}
