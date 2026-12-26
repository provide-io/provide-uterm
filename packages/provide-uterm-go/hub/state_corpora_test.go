//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"maps"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// clocked is a hub at that time.
func clocked(t *testing.T, wall, mono float64, change func(*TermHubConfig)) *TermHub {
	t.Helper()
	clock := NewManualClock(wall)
	clock.SetMonotonic(mono)
	cfg := TermHubConfig{Clock: clock, Logger: discardLogger()}
	if change != nil {
		change(&cfg)
	}
	return NewTermHub(cfg)
}

type encodedFrame struct {
	Name    string
	Message map[string]any
	Encoded string
}

// sameFrames compares the frames as they go out; the keys of a control frame are sorted
// here, and as the sender wrote them there.
func sameFrames(t *testing.T, rows []encodedFrame, encode func(map[string]any) (string, error)) {
	t.Helper()
	for _, row := range rows {
		got, err := encode(row.Message)
		if err != nil {
			t.Fatal(err)
		}
		if !strings.HasPrefix(row.Encoded, "\x10\x02") {
			sharedcorpus.Same(t, row.Name, got, row.Encoded)
			continue
		}
		const head = len("\x10\x0200000000:")
		sharedcorpus.Same(t, row.Name, got[:head], row.Encoded[:head])
		sharedcorpus.Same(t, row.Name, decodeOneControl(t, got), decodeOneControl(t, row.Encoded))
	}
}

// TestWorkerFramesCorpus replays hub_frames_golden: what goes to a worker, and the time of
// day of a time that the server counts.
func TestWorkerFramesCorpus(t *testing.T) {
	var corpus struct {
		Wall, Mono float64
		Frames     []encodedFrame
		MonoToWall []struct{ Mono, Wall *float64 } `json:"mono_to_wall"`
	}
	sharedcorpus.Read(t, "hub_frames", &corpus)
	sameFrames(t, corpus.Frames, encodeWorkerFrame)
	hub := clocked(t, corpus.Wall, corpus.Mono, nil)
	for _, row := range corpus.MonoToWall {
		sharedcorpus.Same(t, "mono_to_wall", monoToWall(hub.clock, row.Mono), row.Wall)
	}
}

// TestBrowserFramesCorpus replays hub_router_golden: what goes to a browser, and who it is
// told has the session.
func TestBrowserFramesCorpus(t *testing.T) {
	var corpus struct {
		Frames []encodedFrame `json:"browser_frames"`
		Owners []struct {
			Name        string
			IsDashboard bool `json:"is_dashboard"`
			IsRest      bool `json:"is_rest"`
			HoldsLease  bool `json:"holds_lease"`
			Frame       map[string]any
		}
	}
	sharedcorpus.Read(t, "hub_router", &corpus)
	sameFrames(t, corpus.Frames, encodeBrowserFrame)
	for _, row := range corpus.Owners {
		hub := clocked(t, 0, 1000, nil)
		st := makeState()
		if row.HoldsLease {
			st.HijackOwner = "me"
		} else if row.IsDashboard {
			st.HijackOwner = "somebody else"
		}
		if st.HijackOwner != nil && !row.IsDashboard {
			st.HijackOwnerExpiresAt = f64p(1)
		}
		if row.IsRest {
			st.HijackSession = restSession("h1", "cli", 1010)
		}
		hub.registry.Put("w1", st)
		frame, err := frameToMap(hub.Router.HijackStateMsgFor(t.Context(), "w1", "me"))
		if err != nil {
			t.Fatal(err)
		}
		// When it ends and the time the frame was made are left out there.
		frame["lease_expires_at"] = nil
		if _, stamped := row.Frame["ts"]; !stamped {
			delete(frame, "ts")
		}
		sharedcorpus.Same(t, row.Name, frame, row.Frame)
	}
}

// TestStateCorpus replays hub_models_golden: when a lease is over, and what is known of a
// worker.
func TestStateCorpus(t *testing.T) {
	var corpus struct {
		Now    float64
		Leases []struct {
			Name             string
			WSPresent        bool     `json:"ws_present"`
			WSExpiresAt      *float64 `json:"ws_expires_at"`
			SessionExpiresAt *float64 `json:"session_expires_at"`

			IsIdle            bool     `json:"is_idle"`
			IsDashboardActive bool     `json:"is_dashboard_active"`
			IsRestActive      bool     `json:"is_rest_active"`
			IsActive          bool     `json:"is_active"`
			RestExpired       bool     `json:"rest_expired"`
			DashExpired       bool     `json:"dash_expired"`
			WSAfter           any      `json:"ws_after"`
			WSExpiresAtAfter  *float64 `json:"ws_expires_at_after"`
			SessionAfter      *float64 `json:"session_after"`
			IsIdleAfter       bool     `json:"is_idle_after"`
		}
		State struct {
			Defaults, Activity map[string]any
			Leaked             bool     `json:"view_mutation_leaked"`
			WS                 string   `json:"applied_ws"`
			Expires            float64  `json:"applied_expires_at"`
			NoLease            bool     `json:"applied_session_is_none"`
			Roles              []string `json:"valid_roles"`
		}
		Events map[string]any
	}
	sharedcorpus.Read(t, "hub_models", &corpus)
	for _, row := range corpus.Leases {
		lease := HijackLease{WSExpiresAt: row.WSExpiresAt}
		if row.WSPresent {
			lease.WS = "ws"
		}
		if row.SessionExpiresAt != nil {
			lease.Session = restSession("h1", "operator", *row.SessionExpiresAt)
		}
		before := []bool{lease.IsIdle(), lease.IsDashboardActive(corpus.Now), lease.IsRESTActive(corpus.Now), lease.IsActive(corpus.Now)}
		rest, dash := lease.Expire(corpus.Now)
		var after *float64
		if lease.Session != nil {
			after = &lease.Session.LeaseExpiresAt
		}
		sharedcorpus.Same(t, row.Name, []any{before, rest, dash, lease.WS, lease.WSExpiresAt, after, lease.IsIdle()}, []any{
			[]bool{row.IsIdle, row.IsDashboardActive, row.IsRestActive, row.IsActive}, row.RestExpired, row.DashExpired,
			row.WSAfter, row.WSExpiresAtAfter, row.SessionAfter, row.IsIdleAfter,
		})
	}

	hub := clocked(t, 0, corpus.Now, nil)
	st := hub.State.GetOrCreate("w1")
	sharedcorpus.Same(t, "defaults", map[string]any{
		"worker_ws_is_none": st.WorkerWS == nil, "browsers": map[string]any{}, "hijack_owner_is_none": st.HijackOwner == nil,
		"hijack_owner_expires_at": st.HijackOwnerExpiresAt, "hijack_session_is_none": st.HijackSession == nil,
		"hijack_pending": st.HijackPending, "input_mode": st.InputMode, "last_snapshot_is_none": st.LastSnapshot == nil,
		"events": append([]map[string]any{}, st.Events...), "events_maxlen": hub.eventDequeMaxlen, "event_seq": st.EventSeq,
		"min_event_seq": st.MinEventSeq, "protocol_version": st.ProtocolVersion, "is_tunnel_worker": st.IsTunnelWorker,
		"graphical_session_is_none": st.GraphicalSession == nil,
	}, corpus.State.Defaults)
	first := st.LastActivityAt
	again := hub.State.GetOrCreate("w2").LastActivityAt
	sharedcorpus.Same(t, "activity", map[string]any{
		"defaults_to_zero": first == 0, "is_monotonic_now": first == corpus.Now, "does_not_go_backwards": again >= first,
	}, corpus.State.Activity)
	st.HijackOwner, st.HijackOwnerExpiresAt = "ws", f64p(corpus.Now+10)
	view := st.Lease()
	view.WS, view.WSExpiresAt = nil, nil
	leaked := st.HijackOwner == nil
	st.ApplyLease(HijackLease{WS: "ws2", WSExpiresAt: f64p(corpus.Now + 20)})
	sharedcorpus.Same(t, "a view of a lease", []any{leaked, st.HijackOwner, st.HijackOwnerExpiresAt, st.HijackSession == nil},
		[]any{corpus.State.Leaked, corpus.State.WS, corpus.State.Expires, corpus.State.NoLease})
	sharedcorpus.Same(t, "valid_roles", slices.Sorted(maps.Keys(validRoles)), corpus.State.Roles)

	// The numbers there are from 0, and here from 1.
	seqs := func(st *WorkerTermState) []int {
		all := []int{}
		for _, one := range st.Events {
			all = append(all, one["seq"].(int)-1)
		}
		return all
	}
	for range hub.eventDequeMaxlen + 3 {
		hub.Router.appendLocked(st, "output", nil)
	}
	kept := seqs(st)
	hub.eventDequeMaxlen = 4
	if _, err := hub.RegisterWorker(t.Context(), "w1", &recordingWorkerWS{}); err != nil {
		t.Fatal(err)
	}
	fewer := seqs(hub.registry.Get("w1"))
	sharedcorpus.Same(t, "events", map[string]any{
		"len_after_overflow": len(kept), "first_seq": kept[0], "last_seq": kept[len(kept)-1],
		"rebuilt_len": len(fewer), "rebuilt_seqs": fewer,
	}, corpus.Events)
}

// TestPresenceCorpus replays hub_presence_golden: whose typing goes to a worker, and what
// a browser that comes back is told.
func TestPresenceCorpus(t *testing.T) {
	var corpus struct {
		Now   float64
		Input []struct {
			Name      string
			InputMode string `json:"input_mode"`
			Role      string
			IsOwner   bool `json:"is_owner"`
			Allowed   bool
		}
		Snapshots     []map[string]any
		ControlFrames map[string]any `json:"control_frames"`
		Roles         struct{ Resolved []string }
	}
	sharedcorpus.Read(t, "hub_presence", &corpus)
	role := ""
	hub := clocked(t, corpus.Now, corpus.Now, func(cfg *TermHubConfig) {
		cfg.ResolveBrowserRole = func(context.Context, BrowserConn, string) (string, bool, error) { return role, true, nil }
	})
	for _, row := range corpus.Input {
		st := NewWorkerTermState()
		st.InputMode, st.HijackOwner, st.HijackOwnerExpiresAt = row.InputMode, "someone-else", f64p(corpus.Now+10)
		if row.IsOwner {
			st.HijackOwner = "asker"
		}
		if row.Role != "" {
			st.Browsers = map[BrowserConn]string{"asker": row.Role}
		}
		sharedcorpus.Same(t, row.Name, hub.Presence.CanSendInput(st, "asker"), row.Allowed)
	}

	live, over := f64p(corpus.Now+10), f64p(corpus.Now-10)
	rest := restSession("h1", "cli", *live)
	workers := map[string]*WorkerTermState{
		"unknown worker":                 nil,
		"idle worker":                    {},
		"worker offline":                 {},
		"hijacked by me":                 {HijackOwner: "asker", HijackOwnerExpiresAt: live},
		"hijacked by someone else":       {HijackOwner: "someone-else", HijackOwnerExpiresAt: live},
		"my hijack has expired":          {HijackOwner: "asker", HijackOwnerExpiresAt: over},
		"rest lease held":                {HijackSession: rest},
		"open input mode":                {InputMode: InputModeOpen},
		"perpetual hold by me":           {HijackOwner: "asker"},
		"my hold lapsed, rest took over": {HijackOwner: "asker", HijackOwnerExpiresAt: over, HijackSession: rest},
	}
	for _, row := range corpus.Snapshots {
		name := row["name"].(string)
		st, known := workers[name]
		if !known {
			t.Fatalf("snapshots: %s", name)
		}
		hub.registry.Pop("w1")
		if st != nil {
			if name != "worker offline" {
				st.WorkerWS = &recordingWorkerWS{}
			}
			if st.InputMode == "" {
				st.InputMode = InputModeHijack
			}
			hub.registry.Put("w1", st)
		}
		got := hub.Presence.RegisterBrowserStateSnapshot("w1", "asker")
		got["name"] = name
		sharedcorpus.Same(t, name, got, row)
	}

	worker := &recordingWorkerWS{}
	hub.registry.Put("w1", &WorkerTermState{WorkerWS: worker, InputMode: InputModeHijack})
	if err := hub.Presence.RequestSnapshot(t.Context(), "w1"); err != nil {
		t.Fatal(err)
	}
	if err := hub.Presence.RequestAnalysis(t.Context(), "w1"); err != nil {
		t.Fatal(err)
	}
	var types, times, lengths, keys []any
	ids := map[any]bool{}
	for _, payload := range worker.sent {
		frame := decodeOneControl(t, payload)
		types, times = append(types, frame["type"]), append(times, frame["ts"])
		lengths, keys = append(lengths, len(frame["req_id"].(string))), append(keys, slices.Sorted(maps.Keys(frame)))
		ids[frame["req_id"]] = true
	}
	sharedcorpus.Same(t, "control_frames", map[string]any{
		"types": types, "timestamps": times, "req_id_lengths": lengths, "req_ids_differ": len(ids) == 2, "keys": keys,
	}, corpus.ControlFrames)

	got := []string{}
	for _, role = range corpus.Roles.Resolved {
		resolved, err := hub.Presence.ResolveRoleForBrowser(t.Context(), "asker", "w1")
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, resolved)
	}
	sharedcorpus.Same(t, "roles", got, corpus.Roles.Resolved)
}
