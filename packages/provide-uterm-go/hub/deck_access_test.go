//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "testing"

func TestDeckAccess(t *testing.T) {
	h, _ := newTestHub(t, nil)
	ws := newBrowserWS("one")
	if _, ok := h.DeckAccess("none", ws); ok {
		t.Fatal("no session")
	}
	st := registerWorkerState(h, "room", &fakeWorkerWS{})
	st.WorkerGeneration = 12
	for _, row := range []struct {
		role, mode string
		allowed    bool
	}{
		{"viewer", "open", false}, {"operator", "open", true}, {"operator", "hijack", false}, {"admin", "hijack", true},
	} {
		st.Browsers[ws], st.InputMode = row.role, row.mode
		if gen, ok := h.DeckAccess("room", ws); ok != row.allowed || gen != 12 {
			t.Fatal(row)
		}
	}
}
