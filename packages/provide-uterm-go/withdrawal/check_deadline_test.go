//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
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
			got := time.Until(h.next(visit, time.Minute, wall()))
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
		if got := time.Until(h.next(visit, time.Minute, wall())); got != time.Minute {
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

// The verdict was valid when the check began. A slow answer must not grant
// another full minute to a sign-in that expired while we waited.
func TestSignInExpiresDuringCheck(t *testing.T) {
	for _, test := range []struct {
		name string
		want time.Duration
	}{
		{"answered", 0},
		{"unanswered", FirstRetry},
	} {
		t.Run(test.name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				h := newHouse()
				if test.want != 0 {
					h.Judge.Authz = silent()
				}
				h.Judge.Definition = func(string) (*serverconfig.SessionDefinition, bool) {
					time.Sleep(2 * time.Second)
					return &h.session, true
				}
				p := bob()
				p.SignedInUntil = new(wall() + 1)
				visit := h.Open("s1", Reader)
				defer visit.Close()
				visit.LetIn(Held{Principal: p, Among: true})
				visit.Change()
				h.Settle(visit)
				ends(t, visit, test.want, test.want, SignedOut)
			})
		})
	}
}

func TestSettlingAnUnchangedVisitKeepsItsDeadline(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := newHouse()
		visit := h.comes(bob())
		defer visit.Close()
		time.Sleep(time.Second)
		h.Settle(visit)
		h.session.Visibility = "private"
		ends(t, visit, RecheckEvery-time.Second, RecheckEvery-time.Second, AccessChanged)
	})
}
