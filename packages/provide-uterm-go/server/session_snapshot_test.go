//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"maps"
	"net/http"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// answeringWorker sends its screen when it is asked for one.
type answeringWorker struct {
	hub    *hub.TermHub
	screen map[string]any
}

func (w *answeringWorker) SendText(_ context.Context, payload string) error {
	if w.screen != nil && strings.Contains(payload, "snapshot_req") {
		go w.hub.CommitSnapshot("w1", w, maps.Clone(w.screen))
	}
	return nil
}

// The screen of a session is the last one that its worker sent, and says how old
// it is; with wait_ms the worker is asked for a new one first.
func TestTheSnapshotOfASessionIsTheHubs(t *testing.T) {
	now := float64(time.Now().Unix())
	later := now + 3600 // newer than any question here
	for name, c := range map[string]struct {
		query         string
		stored, fresh map[string]any // what the hub has, and what the worker answers with
		want          map[string]any
	}{
		"cached": {
			stored: map[string]any{"screen": "old", "ts": now - 60},
			want:   map[string]any{"screen": "old", "snapshot_source": "cache", "snapshot_requested": false},
		},
		"asked for": {
			query: "?wait_ms=5000", stored: map[string]any{"screen": "old", "ts": now - 60},
			fresh: map[string]any{"screen": "new", "ts": later},
			want:  map[string]any{"screen": "new", "snapshot_source": "fresh", "snapshot_requested": true, "snapshot_age_ms": 0.0},
		},
		"asked for in vain": {
			query: "?wait_ms=20", stored: map[string]any{"screen": "old"},
			want: map[string]any{
				"screen": "old", "snapshot_source": "cache", "snapshot_requested": true, "snapshot_age_ms": nil,
			},
		},
		"without a time": {
			stored: map[string]any{"screen": "old", "ts": 0.0},
			want:   map[string]any{"screen": "old", "snapshot_age_ms": nil},
		},
		"never": {query: "?wait_ms=0"},
	} {
		t.Run(name, func(t *testing.T) {
			ts := newTestServer(t, nil)
			ts.reg.add("w1", "admin1", "public")
			worker := &answeringWorker{hub: ts.hub, screen: c.fresh}
			if _, err := ts.hub.RegisterWorker(context.Background(), "w1", worker); err != nil {
				t.Fatal(err)
			}
			if c.stored != nil {
				ts.hub.CommitSnapshot("w1", worker, c.stored)
			}
			rec := ts.do("GET", "/api/sessions/w1/snapshot"+c.query, "", viewerHeaders())
			if c.want == nil {
				if rec.Code != http.StatusOK || strings.TrimSpace(rec.Body.String()) != "null" {
					t.Fatalf("%d %s", rec.Code, rec.Body)
				}
				return
			}
			got := decode(t, rec.Body.Bytes())
			for field, want := range c.want {
				if value, there := got[field]; !there || !reflect.DeepEqual(value, want) {
					t.Errorf("%s: %v, want %v", field, value, want)
				}
			}
			if age, _ := got["snapshot_age_ms"].(float64); name == "cached" && (age < 60_000 || age > 90_000) {
				t.Errorf("age %v", got["snapshot_age_ms"])
			}
			kept, _ := ts.hub.GetLastSnapshot(context.Background(), "w1", nil)
			if _, stamped := kept["snapshot_source"]; stamped {
				t.Error("the hub's own copy was written to")
			}
		})
	}
}

func TestTheWaitForASnapshotIsLimited(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("w1", "admin1", "public")
	for query, status := range map[string]int{
		"wait_ms=10001": 422, "wait_ms=-1": 422, "wait_ms=": 422, "wait_ms=soon": 422,
		"wait_ms=soon&wait_ms=0": 200, "wait_ms=0.0": 200, "": 200,
	} {
		rec := ts.do("GET", "/api/sessions/w1/snapshot?"+query, "", adminHeaders())
		if rec.Code != status {
			t.Errorf("%q: %d %s", query, rec.Code, rec.Body)
		}
	}
	rec := ts.do("GET", "/api/sessions/w1/snapshot?wait_ms=10001", "", adminHeaders())
	want := map[string]any{"detail": []any{map[string]any{
		"type": "less_than_equal", "loc": []any{"query", "wait_ms"}, "input": "10001",
		"msg": "Input should be less than or equal to 10000", "ctx": map[string]any{"le": 10000.0},
	}}}
	if got := decode(t, rec.Body.Bytes()); !reflect.DeepEqual(got, want) {
		t.Errorf("%v", got)
	}
}

// TestQueryIntCorpus replays query_params_golden.json.
func TestQueryIntCorpus(t *testing.T) {
	var rows []struct {
		Input string
		Value *int
		Error map[string]any
	}
	decodeCorpus(t, "query_params", "int_1_500", &rows)
	for _, row := range rows {
		number, fault := readQueryInt(row.Input, 1, 500)
		if row.Value != nil {
			if fault != nil || number != *row.Value {
				t.Errorf("%q: %d %v", row.Input, number, fault)
			}
			continue
		}
		if !reflect.DeepEqual(throughJSON(t, fault), row.Error) {
			t.Errorf("%q: %v, want %v", row.Input, fault, row.Error)
		}
	}
}

// A text is measured in characters, and in the words of the same corpus.
func TestQueryTextCorpus(t *testing.T) {
	var rows []struct {
		Input string
		Error map[string]any
	}
	decodeCorpus(t, "query_params", "str_max_100", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	for _, row := range rows {
		if fault := throughJSON(t, queryTextFault(row.Input, 100)); !reflect.DeepEqual(fault, row.Error) {
			t.Errorf("%q: %v, want %v", row.Input, fault, row.Error)
		}
	}
}

// What a query names is refused out of its range, on every route that takes it.
func TestAQueryOutOfRangeIsRefused(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.setupWorker(t, "w1")
	lease := "/worker/w1/hijack/" + acquireLease(t, ts, "w1", adminHeaders())
	const session = "/api/sessions/w1/"
	tooLong := func(count int) string { return strings.Repeat("%C3%A9", count) }
	for query, wanted := range map[string]int{
		lease + "/snapshot?wait_ms=49":                       422,
		lease + "/snapshot?wait_ms=10001":                    422,
		lease + "/snapshot?wait_ms=50":                       200,
		lease + "/events?after_seq=-1":                       422,
		lease + "/events?limit=0":                            422,
		lease + "/events?limit=2001":                         422,
		lease + "/events?after_seq=0&limit=2000":             200,
		"/api/sessions?limit=0":                              422,
		"/api/sessions?limit=201":                            422,
		"/api/sessions?offset=-1":                            422,
		"/api/sessions?offset=99999999999999999999":          200,
		"/api/sessions?limit=200&q=" + tooLong(200):          200,
		"/api/sessions?q=" + tooLong(201):                    422,
		session + "events?limit=0":                           422,
		session + "events?limit=501":                         422,
		session + "events?limit=ten":                         422,
		session + "events?limit=500":                         200,
		session + "events/watch?timeout_ms=99":               422,
		session + "events/watch?timeout_ms=30001":            422,
		session + "events/watch?max_events=0":                422,
		session + "events/watch?max_events=201":              422,
		session + "events/watch?event_types=" + tooLong(501): 422,
		session + "events/watch?pattern=" + tooLong(201):     422,
		session + "events/watch?timeout_ms=100&max_events=1": 200,
		session + "events/stream?pattern=" + tooLong(201):    422,
		session + "recording/entries?limit=501":              422,
		session + "recording/entries?offset=-1":              422,
		session + "recording/entries?event=" + tooLong(101):  422,
	} {
		if rec := ts.do("GET", query, "", adminHeaders()); rec.Code != wanted {
			t.Errorf("%.80s: %d %.200s, want %d", query, rec.Code, rec.Body, wanted)
		}
	}
}

func throughJSON(t *testing.T, value any) (out map[string]any) {
	t.Helper()
	raw, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatal(err)
	}
	return out
}
