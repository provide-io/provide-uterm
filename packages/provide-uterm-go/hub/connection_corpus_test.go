//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"encoding/json"
	"errors"
	"os"
	"slices"
	"testing"
)

func readHubConnection(t *testing.T, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/hub_connection_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, into); err != nil {
		t.Fatal(err)
	}
}

// heldWorker puts w1 into h with worker, a REST lease that ends at expiry, if that
// is given, and a dashboard that holds it, if owned.
func heldWorker(h *TermHub, worker WorkerWS, expiry *float64, owned bool) *WorkerTermState {
	st := registerWorkerState(h, "w1", worker)
	if expiry != nil {
		st.HijackSession = &HijackSession{HijackID: "h1", LeaseExpiresAt: *expiry}
	}
	if owned {
		forever := 1e9
		st.setDashboardOwner(newBrowserWS("holder"), &forever)
	}
	return st
}

// TestRegistersCorpus replays hub_connection_golden § registers: a worker that comes
// back is let in, and a REST lease on it stays until it expires.
func TestRegistersCorpus(t *testing.T) {
	var corpus struct {
		Now       float64
		Registers []struct {
			Name            string
			HasState        bool     `json:"has_state"`
			RestExpiry      *float64 `json:"rest_expiry"`
			HasOwner        bool     `json:"has_owner"`
			PrevWasHijacked bool     `json:"prev_was_hijacked"`
			SessionAfter    *float64 `json:"session_after"`
			OwnerCleared    bool     `json:"owner_cleared"`
			WorkerAttached  bool     `json:"worker_attached"`
		}
	}
	readHubConnection(t, &corpus)
	if len(corpus.Registers) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Registers {
		h, clock := newTestHub(t, nil)
		clock.SetMonotonic(corpus.Now)
		if row.HasState {
			heldWorker(h, nil, row.RestExpiry, row.HasOwner)
		}
		worker := &fakeWorkerWS{}
		was, err := h.RegisterWorker(bg(), "w1", worker)
		if err != nil || was != row.PrevWasHijacked {
			t.Errorf("%s: %v, %v", row.Name, was, err)
		}
		st := h.registry.Get("w1")
		if (st.HijackSession == nil) != (row.SessionAfter == nil) ||
			st.HijackSession != nil && st.HijackSession.LeaseExpiresAt != *row.SessionAfter {
			t.Errorf("%s: the lease is %+v", row.Name, st.HijackSession)
		}
		if (st.HijackOwner == nil) != row.OwnerCleared || (st.WorkerWS == WorkerWS(worker)) != row.WorkerAttached {
			t.Errorf("%s: owner %v, worker %v", row.Name, st.HijackOwner, st.WorkerWS)
		}
	}
}

// TestDeregistersCorpus replays § deregisters: only the end of the connection that
// stands ends what is held.
func TestDeregistersCorpus(t *testing.T) {
	var corpus struct {
		Now         float64
		Deregisters []struct {
			Name            string
			SameSocket      bool     `json:"same_socket"`
			RestExpiry      *float64 `json:"rest_expiry"`
			HasOwner        bool     `json:"has_owner"`
			ShouldBroadcast bool     `json:"should_broadcast"`
			WasHijacked     bool     `json:"was_hijacked"`
			WorkerCleared   bool     `json:"worker_cleared"`
			SessionCleared  bool     `json:"session_cleared"`
			OwnerCleared    bool     `json:"owner_cleared"`
		}
	}
	readHubConnection(t, &corpus)
	if len(corpus.Deregisters) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Deregisters {
		h, clock := newTestHub(t, nil)
		clock.SetMonotonic(corpus.Now)
		ends := &fakeWorkerWS{}
		var stands WorkerWS = ends
		if !row.SameSocket {
			stands = &fakeWorkerWS{}
		}
		st := heldWorker(h, stands, row.RestExpiry, row.HasOwner)
		if broadcast, was := h.DeregisterWorker(bg(), "w1", ends); broadcast != row.ShouldBroadcast || was != row.WasHijacked {
			t.Errorf("%s: %v, %v", row.Name, broadcast, was)
		}
		if (st.WorkerWS == nil) != row.WorkerCleared || (st.HijackSession == nil) != row.SessionCleared ||
			(st.HijackOwner == nil) != row.OwnerCleared {
			t.Errorf("%s: %+v", row.Name, st)
		}
	}
}

// TestWorkerCapsCorpus replays § worker_caps: a worker that comes back is no new one.
func TestWorkerCapsCorpus(t *testing.T) {
	var corpus struct {
		Rows []struct {
			Name, Reason string
			Existing     []string
			Cap, Code    int
			WorkerID     string `json:"worker_id"`
			Admitted     bool
			WorkersAfter []string `json:"workers_after"`
		} `json:"worker_caps"`
	}
	readHubConnection(t, &corpus)
	if len(corpus.Rows) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Rows {
		h, _ := newTestHub(t, nil)
		h.maxWorkers = row.Cap
		for _, id := range row.Existing {
			registerWorkerState(h, id, &fakeWorkerWS{})
		}
		_, err := h.RegisterWorker(bg(), row.WorkerID, &fakeWorkerWS{})
		var refusal *WebSocketRejection
		if refused := errors.As(err, &refusal); refused == row.Admitted ||
			refused && (refusal.Code != row.Code || refusal.Reason != row.Reason) {
			t.Errorf("%s: %v", row.Name, err)
		}
		if ids := h.registry.Keys(); !slices.Equal(slices.Sorted(slices.Values(ids)), row.WorkersAfter) {
			t.Errorf("%s: left %q", row.Name, ids)
		}
	}
}
