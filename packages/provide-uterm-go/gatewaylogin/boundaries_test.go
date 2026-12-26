//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaylogin

import "testing"

func TestOnlyOpeningRecordsUse(t *testing.T) {
	r := newRig(t)
	p := who("alice", "operator", "acme")
	r.add(p, "a")
	for _, door := range []Door{{Act: "key"}, {Act: "sessions"}, {Act: "open", SessionID: "s1"}} {
		r.now++
		if _, err := r.knock("office", "a", door); err != nil {
			t.Fatal(err)
		}
		keys, err := r.Keys.ListFor(t.Context(), p, false)
		if err != nil || len(keys) != 1 {
			t.Fatalf("keys: %v, %v", keys, err)
		}
		last := keys[0].LastUsedAt
		if last.Valid != (door.Act == "open") || (last.Valid && last.Float64 != r.now) {
			t.Fatalf("after %s: last use %+v", door.Act, last)
		}
	}
}

func TestKeyExpiryBoundaries(t *testing.T) {
	r := newRig(t)
	admin := who("alice", "admin", "acme")
	own, err := r.Keys.AddOwn(t.Context(), admin, keyNamed("a"), "a")
	if err != nil {
		t.Fatal(err)
	}
	given, err := r.Keys.AddFor(t.Context(), admin, keyNamed("b"), "b", Owner{SubjectID: "bob", Role: "viewer", ExpiresInS: 60})
	if err != nil {
		t.Fatal(err)
	}
	r.now = begins + 59
	if r.Keys.WhyRefused(&given) != "" {
		t.Fatal("refused before expiry")
	}
	r.now++
	if r.Keys.WhyRefused(&given) != expiredKey {
		t.Fatal("allowed at expiry")
	}
	r.now = begins + 30*86400 - 1
	if r.Keys.WhyRefused(&own) != "" {
		t.Fatal("refused before 30 idle days")
	}
	r.now++
	if r.Keys.WhyRefused(&own) != idleKey {
		t.Fatal("allowed after 30 idle days")
	}
}
