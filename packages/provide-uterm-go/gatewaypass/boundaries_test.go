//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaypass

import "testing"

func TestAudienceIncludesFirstAndLastPort(t *testing.T) {
	for _, origin := range []string{"https://relay.example:1", "https://relay.example:65535"} {
		if got, err := Audience(origin); err != nil || got != origin {
			t.Errorf("origin %q: %q, %v", origin, got, err)
		}
	}
}

func TestUsedOrdersExpiryStrictly(t *testing.T) {
	same := expiries{{10, "first"}, {10, "second"}}
	if same.Less(0, 1) || same.Less(1, 0) {
		t.Fatal("equal deadlines must compare equal")
	}
	used := NewUsed(2)
	for _, tc := range []struct {
		id         string
		until, now float64
		want       string
	}{
		{"later", 20, 1, ""}, {"first", 10, 2, ""}, {"third", 30, 9, "full"},
		{"third", 30, 10, ""}, {"later", 40, 10, "used"},
	} {
		if got := used.use(tc.id, tc.until, tc.now); got != tc.want {
			t.Fatalf("at %g: %s got %q, want %q", tc.now, tc.id, got, tc.want)
		}
	}
}

// A pass may start exactly at the skew allowance and last the full permitted
// lifetime. Its expiry is exclusive, even at exact clock boundaries.
func TestPassTimeBounds(t *testing.T) {
	v := Verifier{StartedAt: 100}
	p := Pass{IssuedAt: 103, ExpiresAt: 163}
	if why := v.judge(&p, Request{Now: 100}, 3, 166); why != "" {
		t.Fatal(why)
	}
	if why := v.judge(&p, Request{Now: 166}, 3, 166); why != "expired" {
		t.Fatalf("at expiry: %q", why)
	}
	p.ExpiresAt = p.IssuedAt
	if why := v.judge(&p, Request{Now: 100}, 3, 106); why != "lifetime" {
		t.Fatalf("zero lifetime: %q", why)
	}
}
