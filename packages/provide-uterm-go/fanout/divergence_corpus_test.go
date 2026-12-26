//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package fanout

import (
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestDivergenceCorpus replays pydifflib_golden: how alike two answers are, and which of a
// group's answers is the odd one out.
func TestDivergenceCorpus(t *testing.T) {
	var corpus struct {
		Ratios []struct {
			Name, A, B string
			Ratio      float64
		}
		Divergences []struct {
			Name      string
			Outputs   []string
			Threshold float64
			Flags     []bool
		}
	}
	sharedcorpus.Read(t, "pydifflib", &corpus)
	if len(corpus.Ratios) == 0 || len(corpus.Divergences) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Ratios {
		if got := ratio(row.A, row.B); got != row.Ratio {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Ratio)
		}
	}
	for _, row := range corpus.Divergences {
		if got := ComputeDivergence(row.Outputs, row.Threshold); !slices.Equal(got, row.Flags) {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Flags)
		}
	}
}
