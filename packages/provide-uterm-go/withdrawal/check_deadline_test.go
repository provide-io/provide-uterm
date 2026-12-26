//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"testing"
	"testing/synctest"
	"time"
)

// Check the deadline itself before any watcher starts. A schedule that never
// advances would otherwise keep the watcher running at the same fake instant.
func TestNextCheckAtExpiry(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		for _, tc := range []struct {
			expiresIn float64
			next      time.Duration
		}{
			{30.5, 30*time.Second + 500*time.Millisecond + time.Nanosecond},
			{60, time.Minute},
			{90, time.Minute},
		} {
			p := bob()
			p.SignedInUntil = new(wall() + tc.expiresIn)
			visit := h.Open("s1", Reader)
			visit.LetIn(Held{Principal: p})
			got := time.Until(h.next(visit, time.Minute))
			visit.Close()
			if got != tc.next {
				t.Fatalf("sign-in ends in %gs: next check in %s, want %s", tc.expiresIn, got, tc.next)
			}
		}
	})
}

func TestAnExpiredSignInDoesNotShortenTheNextPause(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		p := bob()
		p.SignedInUntil = new(wall())
		visit := h.Open("s1", Reader)
		defer visit.Close()
		visit.LetIn(Held{Principal: p})
		if got := time.Until(h.next(visit, time.Minute)); got != time.Minute {
			t.Fatalf("a deadline already reached caused rechecking in %s", got)
		}
	})
}

func TestClosingAVisitLeavesItsSibling(t *testing.T) {
	h := newHouse()
	first, second := h.Open("s1", Reader), h.Open("s1", Reader)
	defer second.Close()
	first.Close()
	if left := h.Of("s1"); len(left) != 1 || left[0] != second {
		t.Fatal("wrong visits remain after close")
	}
}
