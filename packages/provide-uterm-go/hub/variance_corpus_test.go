//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestVarianceCorpus replays pystats_golden, whose fractions are those of [big.Rat] here.
func TestVarianceCorpus(t *testing.T) {
	var corpus struct {
		Variances []struct {
			Name     string
			Data     []float64
			Variance float64
		}
	}
	sharedcorpus.Read(t, "pystats", &corpus)
	if len(corpus.Variances) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Variances {
		if got := sampleVariance(row.Data); got != row.Variance {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Variance)
		}
	}
}
