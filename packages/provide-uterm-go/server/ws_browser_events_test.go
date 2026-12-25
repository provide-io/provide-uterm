//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// dashboard is a server with worker w1 and what its browsers do.
type dashboard struct {
	*testServer
	t    *testing.T
	ctx  context.Context
	base string
}

func newDashboard(t *testing.T, gate hub.PolicyGate) *dashboard {
	t.Helper()
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			Clock: deps.Clock, PolicyGate: gate, OnMetric: deps.Metrics.Inc, Logger: deps.Logger,
		})
	})
	ts.setupWorker(t, "w1")
	base, stop := wsServer(t, ts)
	t.Cleanup(stop)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	t.Cleanup(cancel)
	return &dashboard{testServer: ts, t: t, ctx: ctx, base: base}
}

func (d *dashboard) browser(subject string) *browserClient {
	d.t.Helper()
	b := dialBrowser(d.t, d.ctx, d.base+"/ws/browser/w1/term", subject, "admin")
	d.t.Cleanup(func() { _ = b.conn.CloseNow() })
	b.waitFrame(d.t, "hello", 5*time.Second)
	b.waitFrame(d.t, "hijack_state", 5*time.Second)
	return b
}

// does has b send something, and returns the frames until its answer to a ping:
// everything that the server had to say about it.
func (d *dashboard) does(b *browserClient, msg map[string]any) (types []string, last map[string]any) {
	d.t.Helper()
	b.send(d.t, d.ctx, msg)
	b.send(d.t, d.ctx, map[string]any{"type": "ping"})
	for {
		select {
		case f := <-b.frames:
			if f["type"] == "pong" {
				return types, last
			}
			types, last = append(types, f["type"].(string)), f
		case <-d.ctx.Done():
			d.t.Fatal("no pong")
		}
	}
}

// happened is the events of w1, the newest of each kind.
func (d *dashboard) happened() map[string]any {
	out := map[string]any{}
	for _, event := range d.hub.GetRecentEvents(d.ctx, "w1", 100) {
		out[event["type"].(string)] = event["data"]
	}
	return out
}

func (d *dashboard) wants(events map[string]any, counters map[string]int) {
	d.t.Helper()
	if got := d.happened(); !reflect.DeepEqual(got, events) {
		d.t.Errorf("events %v, want %v", got, events)
	}
	for name, want := range counters {
		if got := d.metrics.Snapshot()[name]; got != want {
			d.t.Errorf("%s: %d, want %d", name, got, want)
		}
	}
}

// What is done in a dashboard is in the session's events, and counted.
func TestADashboardsHijackIsInTheEvents(t *testing.T) {
	d := newDashboard(t, nil)
	owner, other := d.browser("admin1"), d.browser("admin2")
	by := map[string]any{"owner": "dashboard_ws"}

	d.does(owner, map[string]any{"type": "hijack_step"}) // nobody's yet: not to be stepped
	d.wants(map[string]any{}, map[string]int{"hijack_steps_total": 0})

	d.does(owner, map[string]any{"type": "hijack_request"})
	d.wants(map[string]any{"hijack_acquired": by}, map[string]int{"hijack_acquires_total": 1, "hijack_conflicts_total": 0})

	other.waitFrameWhere(t, "hijack_state", 5*time.Second, func(f map[string]any) bool { return f["hijacked"] == true })
	said, last := d.does(other, map[string]any{"type": "hijack_request"})
	if !reflect.DeepEqual(said, []string{"error", "hijack_state"}) || last["owner"] != "other" {
		t.Errorf("a refused request was answered with %v, last %v", said, last)
	}
	d.wants(map[string]any{"hijack_acquired": by}, map[string]int{"hijack_acquires_total": 1, "hijack_conflicts_total": 1})

	d.does(owner, map[string]any{"type": "hijack_step"})
	long := strings.Repeat("\u00e9", 121)
	d.does(owner, map[string]any{"type": "input", "data": long})
	// Not theirs to release, and nothing is said of it.
	if said, _ := d.does(other, map[string]any{"type": "hijack_release"}); len(said) != 0 {
		t.Errorf("a release by somebody else was answered with %v", said)
	}
	done := map[string]any{
		"hijack_acquired": by, "hijack_step": by,
		"input_send": map[string]any{"owner": "dashboard_ws", "keys": long[:240]},
	}
	d.wants(done, map[string]int{"hijack_steps_total": 1, "hijack_releases_total": 0})

	d.does(owner, map[string]any{"type": "hijack_release"})
	done["hijack_released"] = by
	d.wants(done, map[string]int{"hijack_releases_total": 1})
}

// failingWorker takes nothing once it is broken.
type failingWorker struct{ broken atomic.Bool }

func (w *failingWorker) SendText(context.Context, string) error {
	if w.broken.Load() {
		return errors.New("socket gone")
	}
	return nil
}

// A dashboard is told when what it sent did not arrive, and it is no event.
func TestADashboardIsToldThatTheWorkerIsGone(t *testing.T) {
	for sent, answer := range map[string]string{
		"hijack_step": "No worker connected for this session.",
		"input":       "Worker connection lost.",
	} {
		d := newDashboard(t, nil)
		worker := &failingWorker{}
		if _, err := d.hub.RegisterWorker(d.ctx, "w1", worker); err != nil {
			t.Fatal(err)
		}
		owner := d.browser("admin1")
		d.does(owner, map[string]any{"type": "hijack_request"})
		before := d.happened()
		worker.broken.Store(true)
		for _, when := range []string{"as it breaks", "after"} {
			said, last := d.does(owner, map[string]any{"type": sent, "data": "x"})
			if !reflect.DeepEqual(said, []string{"error"}) || last["message"] != answer {
				t.Errorf("%s %s: %v, last %v", sent, when, said, last)
			}
		}
		d.wants(before, map[string]int{"hijack_steps_total": 0})
	}
}

// Input that a policy let through is written down as it was typed: the whole
// line.
func TestAnAllowedLineIsInTheEvents(t *testing.T) {
	d := newDashboard(t, allowGate{})
	owner := d.browser("admin1")
	d.does(owner, map[string]any{"type": "hijack_request"})
	d.does(owner, map[string]any{"type": "input", "data": "l"})
	if _, there := d.happened()["input_send"]; there {
		t.Error("half a line was sent")
	}
	d.does(owner, map[string]any{"type": "input", "data": "s\r"})
	want := map[string]any{"owner": "dashboard_ws", "keys": "ls\r"}
	if got := d.happened()["input_send"]; !reflect.DeepEqual(got, want) {
		t.Errorf("input_send %v, want %v", got, want)
	}
}

func TestARefusedLeaseIsCountedAsAConflict(t *testing.T) {
	d := newDashboard(t, nil)
	acquireLease(t, d.testServer, "w1", adminHeaders())
	d.do("POST", "/worker/w1/hijack/acquire", `{}`, adminHeaders())
	if got := d.metrics.Snapshot()["hijack_conflicts_total"]; got != 1 {
		t.Errorf("hijack_conflicts_total %d", got)
	}
}

// A guard that was not given is null in the event, and not an empty one.
func TestTheSendEventHasOnlyTheGuardsThatWereGiven(t *testing.T) {
	d := newDashboard(t, nil)
	d.hub.CommitSnapshot("w1", d.setupWorker(t, "w1"), map[string]any{"screen": "$ "})
	lease := acquireLease(t, d.testServer, "w1", adminHeaders())
	for given, want := range map[string][2]any{
		``: {nil, nil},
		`, "expect_prompt_id": "", "expect_regex": ".*"`: {"", ".*"},
	} {
		rec := d.do("POST", "/worker/w1/hijack/"+lease+"/send", `{"keys": "x"`+given+`}`, adminHeaders())
		event, _ := d.happened()["hijack_send"].(map[string]any)
		wanted := map[string]any{"hijack_id": lease, "keys": "x", "expect_prompt_id": want[0], "expect_regex": want[1]}
		if !reflect.DeepEqual(event, wanted) {
			t.Errorf("%s: %d %v, want %v", given, rec.Code, event, wanted)
		}
	}
}
