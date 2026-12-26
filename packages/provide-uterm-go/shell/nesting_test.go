//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"strings"
	"testing"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// The header of a cast that nests deeper than it may is invalid, and such an event is
// left out.
func TestACastNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		event := `[0.0,"o","shown"`
		for part, lines := range map[string][2]string{
			"header": {`{"version":2,"pad":` + nesting(depth-1) + `}`, event + `]`},
			"event":  {`{"version":2}`, event + `,` + nesting(depth-1) + `]`},
		} {
			d, url := serveText(t, lines[0]+"\n"+lines[1])
			if plays := dispatchResult(t, d, "cast "+url).Animated != nil; plays != may {
				t.Errorf("%s, %d deep: plays: %v", part, depth, plays)
			}
		}
	}
}
