//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import "testing"

// TestShownURLCorpus replays security_requests_golden.json: how a URL appears
// in a log, an error or a listing.
func TestShownURLCorpus(t *testing.T) {
	var rows []struct{ URL, Shown string }
	corpus(t, "security_requests", "shown_urls", &rows)
	for _, row := range rows {
		if got := DisplayURL(row.URL); got != row.Shown {
			t.Errorf("DisplayURL(%q) = %q, want %q", row.URL, got, row.Shown)
		}
	}
}
