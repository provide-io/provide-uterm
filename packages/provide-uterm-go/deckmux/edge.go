//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"math"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
)

// ViewportToEdgeRange converts a viewport scroll position to (topPct,
// heightPct) edge-bar fractions in [0,1], each rounded to 4 decimals.
// Mirrors Python viewport_to_edge_range: a non-positive totalLines yields the
// full-height default (0.0, 1.0).
func ViewportToEdgeRange(scrollTopLine, visibleLines, totalLines int) (topPct, heightPct float64) {
	if totalLines <= 0 {
		return 0.0, 1.0
	}
	top := float64(scrollTopLine) / float64(totalLines)
	height := math.Min(float64(visibleLines)/float64(totalLines), 1.0-top)
	return pynumber.Round(top, 4), pynumber.Round(height, 4)
}

// LineToEdgePosition converts a single line number to an edge-bar position in
// [0,1], rounded to 4 decimals. Mirrors Python line_to_edge_position.
func LineToEdgePosition(line, totalLines int) float64 {
	if totalLines <= 0 {
		return 0.0
	}
	return pynumber.Round(math.Min(float64(line)/float64(totalLines), 1.0), 4)
}

// ScrollCenterLine returns the center line of a viewport (scrollTop +
// visibleLines//2), matching Python scroll_center_line.
func ScrollCenterLine(scrollTop, visibleLines int) int {
	return scrollTop + visibleLines/2
}
