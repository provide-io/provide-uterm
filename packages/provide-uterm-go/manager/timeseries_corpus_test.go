//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"os"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestTimeseriesCorpus replays timeseries_golden: the rows since the last start, and what
// is read of a file that nobody else keeps in order.
func TestTimeseriesCorpus(t *testing.T) {
	var corpus struct {
		Constants map[string]any
		Epochs    []struct {
			Name          string
			Rows, Trimmed []map[string]any
		}
		Tails []struct {
			Name, Contents string
			Limit          int
			Rows           []any
		}
		MissingFile []any `json:"missing_file"`
	}
	sharedcorpus.Read(t, "timeseries", &corpus)
	sharedcorpus.Same(t, "constants", map[string]any{
		"epoch_turn_drop_ratio": EpochTurnDropRatio, "epoch_turn_drop_min": EpochTurnDropMin,
	}, corpus.Constants)
	for _, row := range corpus.Epochs {
		sharedcorpus.Same(t, row.Name, trimToLatestEpoch(row.Rows), row.Trimmed)
	}
	fresh := func() *TimeseriesManager {
		return NewTimeseriesManager(func() *SwarmStatus { return nil }, t.TempDir(), 1, nil, nil)
	}
	for _, row := range corpus.Tails {
		tm := fresh()
		if err := os.WriteFile(tm.Path, []byte(row.Contents), 0o600); err != nil {
			t.Fatal(err)
		}
		sharedcorpus.Same(t, row.Name, tm.ReadTail(row.Limit), row.Rows)
	}
	sharedcorpus.Same(t, "missing_file", fresh().ReadTail(10), corpus.MissingFile)
}
