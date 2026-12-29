//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "testing"

// A resume token is good for as long as it is configured to be, five minutes if
// nothing is said, and never less than a second.
func TestHowLongAResumeTokenIsGood(t *testing.T) {
	for configured, want := range map[float64]float64{0: 300, 60: 60, 0.5: 1} {
		h, _ := newTestHub(t, func(cfg *TermHubConfig) { cfg.ResumeTTLS = configured })
		if got := h.ResumeTTLS(); got != want {
			t.Errorf("%v s configured: %v s", configured, got)
		}
	}
}
