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
	"time"
)

// TestArrivalsCorpus replays hub_connection_golden § arrivals: which of several
// connections of one worker stands, and what the others are told.
func TestArrivalsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/hub_connection_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Arrivals []struct {
			Name  string
			Steps []struct {
				Action, Connection string
				Arrival            uint64
			}
			Refused []string
			Stands  string
			Closed  map[string][]closeFrame
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Arrivals) == 0 {
		t.Fatal("no arrivals")
	}
	for _, row := range corpus.Arrivals {
		h, _ := newTestHub(t, nil)
		connections := map[string]*fakeWorkerWS{}
		refused := []string{}
		for _, step := range row.Steps {
			if connections[step.Connection] == nil {
				connections[step.Connection] = &fakeWorkerWS{}
			}
			ws := connections[step.Connection]
			if step.Action == "end" {
				h.DeregisterWorker(bg(), "w1", ws)
				continue
			}
			_, err := h.RegisterWorkerWithTransport(bg(), "w1", ws, false, step.Arrival)
			if errors.Is(err, ErrWorkerReplaced) {
				refused = append(refused, step.Connection)
				CloseReplaced(bg(), ws) // as the routes do
			} else if err != nil {
				t.Errorf("%s: %v", row.Name, err)
			}
		}
		if !slices.Equal(refused, row.Refused) {
			t.Errorf("%s: refused %q, want %q", row.Name, refused, row.Refused)
		}
		if !h.IsActiveWorker(bg(), "w1", connections[row.Stands]) {
			t.Errorf("%s: %s does not stand", row.Name, row.Stands)
		}
		for name, ws := range connections {
			closed := func() []closeFrame {
				ws.mu.Lock()
				defer ws.mu.Unlock()
				return slices.Clone(ws.closes)
			}
			// Told in the background.
			for i := 0; i < 1000 && len(closed()) < len(row.Closed[name]); i++ {
				time.Sleep(time.Millisecond)
			}
			if !slices.Equal(closed(), row.Closed[name]) {
				t.Errorf("%s: %s was told %v, want %v", row.Name, name, closed(), row.Closed[name])
			}
		}
	}
}

// Without a number of its own, a connection arrives when it is registered.
func TestAConnectionArrivesWhenItIsRegistered(t *testing.T) {
	h, _ := newTestHub(t, nil)
	older, newer := h.NextArrival(), &fakeWorkerWS{}
	if _, err := h.RegisterWorker(bg(), "w1", newer); err != nil {
		t.Fatal(err)
	}
	if _, err := h.RegisterWorkerWithTransport(bg(), "w1", &fakeWorkerWS{}, true, older); !errors.Is(err, ErrWorkerReplaced) {
		t.Errorf("the older one: %v", err)
	}
	if st := h.registry.Get("w1"); st.WorkerWS != newer || st.IsTunnelWorker {
		t.Error("the newer one does not stand")
	}
}
