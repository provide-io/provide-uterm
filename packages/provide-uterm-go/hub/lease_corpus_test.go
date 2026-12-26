//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// corpusHub is what the reference's fake hub is: it lets the roles of the browsers decide
// in open mode, and only takes note of what it is asked.
type corpusHub struct{ *fakeLeaseHub }

func (h corpusHub) CanSendInput(st *WorkerTermState, ws BrowserConn) bool {
	if st.InputMode == InputModeOpen {
		return st.Browsers[ws] == "operator" || st.Browsers[ws] == "admin"
	}
	return h.IsDashboardHijackActive(st) && st.HijackOwner == ws
}

func (h corpusHub) AppendEvent(_ context.Context, _, eventType string) error {
	h.seq = append(h.seq, "append_event:"+eventType)
	return nil
}

func (h corpusHub) RecheckAndResume(context.Context, string, float64) error {
	h.seq = append(h.seq, "recheck")
	return nil
}

// told is what the hub was asked, as the reference calls it.
func (h corpusHub) told() []string {
	names := []string{}
	for _, name := range h.seq {
		if full, short := map[string]string{
			"notify": "notify_hijack_changed", "broadcast": "broadcast_hijack_state",
			"prune": "prune_if_idle", "recheck": "recheck_and_resume",
		}[name]; short {
			name = full
		}
		names = append(names, name)
	}
	return names
}

// held is who has the worker w1, as the case under test needs it.
type held struct {
	owner        BrowserConn
	ownerExpires *float64
	session      *HijackSession
	pending      *string
	mode         string
	disconnected bool
	missing      bool
	failing      bool
}

// leases is a manager with that, and the state of w1, nil if it is missing.
func (c held) leases(t *testing.T, dashboardS int) (*HijackLeaseManager, *WorkerTermState, corpusHub) {
	t.Helper()
	f := makeManager(t, dashboardS)
	fake := corpusHub{f.hub}
	f.mgr.hub = fake
	if c.missing {
		return f.mgr, nil, fake
	}
	st := makeState()
	if c.failing {
		st.WorkerWS = &recordingWorkerWS{err: errors.New("socket closed")}
	}
	if c.disconnected {
		st.WorkerWS = nil
	}
	if c.mode != "" {
		st.InputMode = c.mode
	}
	st.HijackOwner, st.HijackOwnerExpiresAt, st.HijackSession, st.HijackPending = c.owner, c.ownerExpires, c.session, c.pending
	f.registry.Put("w1", st)
	return f.mgr, st, fake
}

// TestLeaseCorpus replays hub_lease_golden: who may have a worker, for how long, and what
// becomes of it.
func TestLeaseCorpus(t *testing.T) {
	const now = 1000.0
	const leaseS = 30
	ctx := t.Context()
	var corpus struct {
		Now                float64
		DashboardLeaseS    int `json:"dashboard_lease_s"`
		Clamps             []map[string]any
		ComputeExpirations []map[string]any `json:"compute_expirations"`
		AcquireRest        []map[string]any `json:"acquire_rest"`
		AcquireWs          []map[string]any `json:"acquire_ws"`
		Touch, Release     map[string]any
		RestLifecycle      map[string]any `json:"rest_lifecycle"`
		Cleanup            map[string]any
		DeadBrowsers       map[string]any `json:"dead_browsers"`
		Input, Events      map[string]any
		GetSession         map[string]any `json:"get_session"`
	}
	sharedcorpus.Read(t, "hub_lease", &corpus)
	sharedcorpus.Same(t, "now and the lease", []float64{now, leaseS}, []float64{corpus.Now, float64(corpus.DashboardLeaseS)})
	live, over := f64p(now+10), f64p(now-10)
	rest := func(expires *float64) *HijackSession { return restSession("h1", "operator", *expires) }
	number := func(row map[string]any, key string) *float64 {
		if v, is := row[key].(float64); is {
			return &v
		}
		return nil
	}

	for _, row := range corpus.Clamps {
		asked := int(row["requested"].(float64))
		mgr, _, _ := held{missing: true}.leases(t, asked)
		made := mgr.DashboardHijackLeaseS()
		mgr.SetDashboardHijackLeaseS(asked)
		sharedcorpus.Same(t, "clamps", []int{made, mgr.DashboardHijackLeaseS()}, []any{row["clamped"], row["via_setter"]})
	}
	for _, row := range corpus.ComputeExpirations {
		st := NewWorkerTermState()
		st.HijackOwner, st.HijackOwnerExpiresAt = row["owner"], number(row, "owner_expires_at")
		if at := number(row, "session_expires_at"); at != nil {
			st.HijackSession = rest(at)
		}
		browser, session := ComputeLeaseExpirations(st, now)
		sharedcorpus.Same(t, "compute_expirations: "+row["name"].(string), []any{browser, session, st.HijackOwner}, []any{row["browser_expired"], row["rest_expired"], row["owner_after"]})
	}

	cases := map[string]held{
		"unknown worker":                         {missing: true},
		"worker not connected":                   {disconnected: true},
		"open input mode":                        {mode: InputModeOpen},
		"open input mode is not a guard here":    {mode: InputModeOpen},
		"dashboard hijack held":                  {owner: "other", ownerExpires: live},
		"rest lease held":                        {session: rest(live)},
		"another acquire reserving":              {pending: strp("other")},
		"expired dashboard lease does not block": {owner: "ws", ownerExpires: over},
		"expired rest lease does not block":      {session: rest(over)},
		"pause send fails":                       {failing: true},
		"granted":                                {},
	}
	for _, row := range corpus.AcquireRest {
		name := row["name"].(string)
		c, known := cases[name]
		if !known {
			t.Fatalf("acquire_rest: %s", name)
		}
		if c.session != nil {
			again := *c.session
			c.session = &again
		}
		mgr, st, _ := c.leases(t, leaseS)
		ok, reason, err := mgr.TryAcquireRest(ctx, "w1", "cli", 90, "new", now, nil)
		if err != nil {
			t.Fatal(err)
		}
		got := map[string]any{
			"name": name, "ok": ok, "reason": noneIfEmpty(reason), "session_hijack_id": nil, "session_expires_at": nil,
			"pending_after": nil, "worker_ws_cleared": false, "pause_sent": false,
		}
		if st != nil {
			got["pending_after"], got["worker_ws_cleared"] = st.HijackPending, st.WorkerWS == nil
			if worker, connected := st.WorkerWS.(*recordingWorkerWS); connected {
				got["pause_sent"] = worker.sentCount() > 0
			}
			if st.HijackSession != nil {
				got["session_hijack_id"], got["session_expires_at"] = st.HijackSession.HijackID, st.HijackSession.LeaseExpiresAt
			}
		}
		sharedcorpus.Same(t, "acquire_rest: "+name, got, row)
	}
	for _, row := range corpus.AcquireWs {
		name := row["name"].(string)
		mgr, st, _ := cases[name].leases(t, leaseS)
		ok, reason := mgr.TryAcquireWs("w1", "browser")
		got := map[string]any{"name": name, "ok": ok, "reason": noneIfEmpty(reason), "owner_is_browser": false, "owner_expires_at": nil}
		if st != nil {
			got["owner_is_browser"], got["owner_expires_at"] = st.HijackOwner == "browser", st.HijackOwnerExpiresAt
		}
		sharedcorpus.Same(t, "acquire_ws: "+name, got, row)
	}

	mgr, _, _ := held{owner: "browser", ownerExpires: f64p(now + 1)}.leases(t, leaseS)
	perpetual, _, _ := held{owner: "browser"}.leases(t, leaseS)
	nobody, _, _ := held{}.leases(t, leaseS)
	sharedcorpus.Same(t, "touch", map[string]any{
		"default_ttl": mgr.TouchOwner("w1", nil), "explicit": mgr.TouchOwner("w1", new(120)),
		"clamped_high": mgr.TouchOwner("w1", new(9999)), "clamped_low": mgr.TouchOwner("w1", new(0)),
		"unknown": mgr.TouchOwner("nope", nil), "matching": mgr.TouchIfOwner("w1", "browser"),
		"mismatched": mgr.TouchIfOwner("w1", "other"), "perpetual_touch": perpetual.TouchIfOwner("w1", "browser"),
		"no_owner": nobody.TouchOwner("w1", nil),
	}, corpus.Touch)

	release := func(c held) any {
		mgr, st, _ := c.leases(t, leaseS)
		ok, restActive := mgr.TryReleaseWs("w1", "browser")
		return map[string]any{"ok": ok, "rest_active": restActive, "owner_cleared": st.HijackOwner == nil}
	}
	unknown, _, _ := held{missing: true}.leases(t, leaseS)
	ok, restActive := unknown.TryReleaseWs("nope", "browser")
	sharedcorpus.Same(t, "release", map[string]any{
		"unknown_worker":           []bool{ok, restActive},
		"owner_matches":            release(held{owner: "browser", ownerExpires: live}),
		"owner_mismatch":           release(held{owner: "other", ownerExpires: live}),
		"owner_mismatch_with_rest": release(held{owner: "other", ownerExpires: live, session: rest(live)}),
		"released_with_rest_live":  release(held{owner: "browser", ownerExpires: live, session: rest(live)}),
		"lease_expired":            release(held{owner: "browser", ownerExpires: over}),
	}, corpus.Release)

	mgr, _, fake := held{session: rest(live)}.leases(t, leaseS)
	both, _, _ := held{owner: "browser", ownerExpires: live, session: rest(live)}.leases(t, leaseS)
	past, _, _ := held{session: rest(over)}.leases(t, leaseS)
	released := func(mgr *HijackLeaseManager) []bool {
		done, resume := mgr.ReleaseRest("w1", "h1")
		return []bool{done, resume}
	}
	sharedcorpus.Same(t, "rest_lifecycle", map[string]any{
		"extended": mgr.ExtendLease("w1", "h1", "operator", 90, now), "wrong_id": mgr.ExtendLease("w1", "nope", "operator", 90, now),
		"wrong_owner": mgr.ExtendLease("w1", "h1", "impostor", 90, now), "wrong_owner_metric": slices.Clone(fake.metrics),
		"unknown_worker": mgr.ExtendLease("nope", "h1", "operator", 90, now),
		"fresh":          mgr.GetFreshExpiry("w1", "h1", 0), "fresh_wrong_id": mgr.GetFreshExpiry("w1", "nope", -1),
		"fresh_unknown": mgr.GetFreshExpiry("nope", "h1", -2),
		"valid":         mgr.CheckValid("w1", "h1"), "valid_wrong_id": mgr.CheckValid("w1", "nope"),
		"valid_unknown": mgr.CheckValid("nope", "h1"), "valid_expired": past.CheckValid("w1", "h1"),
		"released": released(mgr), "released_twice": released(mgr), "released_with_dashboard": released(both),
	}, corpus.RestLifecycle)

	sweep := func(c held) any {
		mgr, st, fake := c.leases(t, leaseS)
		changed, err := mgr.CleanupExpired(ctx, "w1")
		if err != nil {
			t.Fatal(err)
		}
		return map[string]any{
			"changed": changed, "calls": fake.told(), "owner_cleared": st.HijackOwner == nil, "session_cleared": st.HijackSession == nil,
		}
	}
	missing, err := unknown.CleanupExpired(ctx, "nope")
	if err != nil {
		t.Fatal(err)
	}
	sharedcorpus.Same(t, "cleanup", map[string]any{
		"unknown_worker": missing, "idle": sweep(held{}),
		"nothing_expired":             sweep(held{owner: "browser", ownerExpires: live, session: rest(live)}),
		"dashboard_expired":           sweep(held{owner: "browser", ownerExpires: over}),
		"rest_expired":                sweep(held{session: rest(over)}),
		"both_expired":                sweep(held{owner: "browser", ownerExpires: over, session: rest(over)}),
		"dashboard_expired_rest_live": sweep(held{owner: "browser", ownerExpires: over, session: rest(live)}),
	}, corpus.Cleanup)

	remove := func(c held, dead string) any {
		mgr, st, fake := c.leases(t, leaseS)
		st.Browsers = map[BrowserConn]string{"browser": "operator", "other": "viewer"}
		notified, err := mgr.RemoveDeadBrowsers(ctx, "w1", []BrowserConn{dead})
		if err != nil {
			t.Fatal(err)
		}
		left := []string{}
		for browser := range st.Browsers {
			left = append(left, browser.(string))
		}
		return map[string]any{
			"notified": notified, "browsers_left": left, "owner_cleared": st.HijackOwner == nil, "calls": fake.told(),
		}
	}
	missing, err = unknown.RemoveDeadBrowsers(ctx, "nope", []BrowserConn{"browser"})
	if err != nil {
		t.Fatal(err)
	}
	mine := held{owner: "browser", ownerExpires: live}
	sharedcorpus.Same(t, "dead_browsers", map[string]any{
		"unknown_worker": missing, "non_owner_died": remove(mine, "other"), "owner_died": remove(mine, "browser"),
		"owner_died_rest_live":     remove(held{owner: "browser", ownerExpires: live, session: rest(live)}, "browser"),
		"owner_died_lease_expired": remove(held{owner: "browser", ownerExpires: over}, "browser"),
	}, corpus.DeadBrowsers)

	prepare := func(mode, role string, owner BrowserConn) any {
		c := held{mode: mode, owner: owner}
		if owner != nil {
			c.ownerExpires = f64p(now + 1)
		}
		mgr, st, _ := c.leases(t, leaseS)
		if role != "" {
			st.Browsers = map[BrowserConn]string{"browser": role}
		}
		return map[string]any{"allowed": mgr.PrepareBrowserInput("w1", "browser"), "owner_expires_at": st.HijackOwnerExpiresAt}
	}
	open, _, _ := held{mode: InputModeOpen}.leases(t, leaseS)
	taken, _, _ := mine.leases(t, leaseS)
	sharedcorpus.Same(t, "input", map[string]any{
		"open_mode": open.IsInputOpenMode("w1"), "unknown_mode": open.IsInputOpenMode("nope"),
		"unknown_prepare": open.PrepareBrowserInput("nope", "browser"),
		"still_hijacked":  taken.StillHijacked("w1"), "still_hijacked_unknown": taken.StillHijacked("nope"),
		"hijack_mode_owner": prepare("hijack", "", "browser"), "hijack_mode_not_owner": prepare("hijack", "", "other"),
		"open_mode_viewer": prepare("open", "viewer", nil), "open_mode_operator": prepare("open", "operator", nil),
		"open_mode_admin": prepare("open", "admin", nil), "open_mode_unknown_role": prepare("open", "", nil),
	}, corpus.Input)

	mgr, st, _ := held{session: rest(live)}.leases(t, leaseS)
	for seq := 1; seq < 8; seq++ {
		st.Events = append(st.Events, map[string]any{"seq": seq, "type": "output"})
	}
	st.EventSeq, st.MinEventSeq = 7, 1
	events := func(id string, after, limit int) (map[string]any, []any) {
		data, seqs := mgr.GetEventsData("w1", id, rest(f64p(now+5)), after, limit), []any{}
		for _, row := range data["rows"].([]map[string]any) {
			seqs = append(seqs, row["seq"])
		}
		return data, seqs
	}
	window, few := events("h1", 2, 3)
	_, all := events("h1", 0, 100)
	stale, _ := events("other", 0, 1)
	sharedcorpus.Same(t, "events", map[string]any{
		"window_seqs": few, "window_latest_seq": window["latest_seq"], "window_min_event_seq": window["min_event_seq"],
		"window_fresh_expires": window["fresh_expires"], "all_seqs": all, "stale_fresh_expires": stale["fresh_expires"],
	}, corpus.Events)

	session := func(mgr *HijackLeaseManager, worker, id string) *HijackSession {
		found, err := mgr.GetRestSession(ctx, worker, id)
		if err != nil {
			t.Fatal(err)
		}
		return found
	}
	past, pastState, _ := held{session: rest(over)}.leases(t, leaseS)
	expired := session(past, "w1", "h1")
	sharedcorpus.Same(t, "get_session", map[string]any{
		"live_hijack_id": session(mgr, "w1", "h1").HijackID, "wrong_id_is_none": session(mgr, "w1", "other") == nil,
		"expired_is_none": expired == nil, "expired_session_cleared": pastState.HijackSession == nil,
		"unknown_is_none": session(unknown, "nope", "h1") == nil,
	}, corpus.GetSession)
}

func noneIfEmpty(text string) any {
	if text == "" {
		return nil
	}
	return text
}
