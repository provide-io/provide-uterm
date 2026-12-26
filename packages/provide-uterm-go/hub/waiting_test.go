//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "testing"

func TestWhatWaitsForABrowser(t *testing.T) {
	var waiting Waiting[string]
	mustFalse(t, waiting.Left(), "nothing waits")
	mustTrue(t, waiting.Keep("a request", MaxWaitingChars, false), "as much as may wait")
	mustTrue(t, waiting.Keep("output", 1, true), "output gives way")
	mustTrue(t, waiting.Missed, "it is said to be missed")
	mustTrue(t, waiting.Keep("more", 1, true), "what follows gives way at once")
	mustEqual(t, waiting.Chars, MaxWaitingChars, "characters")
	mustEqual(t, waiting.Take(), "a request", "the first")
	mustEqual(t, waiting.Chars, 0, "characters")
	mustTrue(t, waiting.Left(), "the last screen is to be sent")
	waiting.Missed = false
	mustFalse(t, waiting.Left(), "it was sent")
	mustFalse(t, waiting.Keep("too much", MaxWaitingChars+1, false), "too much without output")
}
