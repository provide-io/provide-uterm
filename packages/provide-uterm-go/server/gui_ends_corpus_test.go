//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"reflect"
	"slices"
	"testing"

	"google.golang.org/grpc"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// openConsole is a console that knows whether it was closed.
type openConsole struct {
	gui.GraphicalSession
	open bool
}

func (c *openConsole) Close() error { c.open = false; return nil }

// TestConsolesEndCorpus replays guiroutes_golden § ends: a session that ends takes the
// console attached to it along, and the pages it is watched on; a worker that goes
// takes the attached one once nobody is left.
func TestConsolesEndCorpus(t *testing.T) {
	var rows []struct {
		Name, Event        string
		There              []string
		ConsoleOpen        bool `json:"console_open"`
		AttachedAfterwards bool `json:"attached_afterwards"`
		PageOpen           bool `json:"page_open"`
		Status             int
	}
	decodeCorpus(t, "guiroutes", "ends", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	for _, row := range rows {
		ts := attachTestServer(t, memoryTarget("gt-mem", "acme"))
		ts.reg.add("w1", "admin1", "public")
		ts.reg.inTenant("w1", new("acme"))
		ctx, consoles := t.Context(), ts.hub.Registry
		worker, browser := &fakeWorkerWS{}, &silentApprovalBrowser{}
		there := func(who string) bool { return slices.Contains(row.There, who) }
		if there("worker") {
			if _, err := ts.hub.RegisterWorker(ctx, "w1", worker); err != nil {
				t.Fatal(err)
			}
		}
		if there("browser") {
			if _, err := ts.hub.RegisterBrowser(ctx, "w1", browser, "admin", false); err != nil {
				t.Fatal(err)
			}
		}
		if there("lease") {
			if ok, reason, err := ts.hub.TryAcquireRestHijack(ctx, "w1", "a", 60, "h1", 1, nil); !ok || err != nil {
				t.Fatal(reason, err)
			}
		}
		console := &openConsole{open: true}
		if !consoles.AttachConsole("w1", console, nil) {
			t.Fatal("not attached")
		}
		over, stop := consoles.UntilSessionEnds("w1")
		status := 0
		switch row.Event {
		case "session deleted":
			consoles.EndSession("w1")
		case "worker gone":
			ts.hub.DeregisterWorker(ctx, "w1", worker)
			_ = ts.hub.PruneIfIdle(ctx, "w1")
		case "browser gone":
			if _, err := ts.hub.CleanupBrowserDisconnect(ctx, "w1", browser, false); err != nil {
				t.Fatal(err)
			}
		case "lease released":
			ts.hub.ReleaseRestHijack("w1", "h1")
		case "attached again":
			status = ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-mem"}`, tenantHeaders("admin", "acme")).Code
		default:
			t.Fatalf("%s: what is %q", row.Name, row.Event)
		}
		page := true
		select {
		case <-over:
			page = false
		default:
		}
		stop()
		got := []any{console.open, consoles.Console("w1") != nil, page, status}
		if want := []any{row.ConsoleOpen, row.AttachedAfterwards, row.PageOpen, row.Status}; !reflect.DeepEqual(got, want) {
			t.Errorf("%s: %v, want %v", row.Name, got, want)
		}
	}
}

// deletedMeanwhile is a console whose session is deleted while it gets ready.
type deletedMeanwhile struct {
	gui.GraphicalSession
	ctx     context.Context
	session *hub.WorkerRegistry
}

func (c *deletedMeanwhile) RunHandshakeAndLoop() error { <-c.ctx.Done(); return nil }
func (c *deletedMeanwhile) WaitReady(context.Context) error {
	c.session.EndSession("w1")
	return nil
}

func TestASessionDeletedWhileItsConsoleIsDialledDoesNotGetIt(t *testing.T) {
	var want struct {
		Status             int
		Response           map[string]any
		ConsoleOpen        bool `json:"console_open"`
		AttachedAfterwards bool `json:"attached_afterwards"`
	}
	decodeCorpus(t, "guiroutes", "deleted_while_dialled", &want)
	ts := attachTestServer(t, litevirtTarget("lab", "acme", "127.0.0.1:1"))
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", new("acme"))
	console := &deletedMeanwhile{session: ts.hub.Registry}
	orig := newLitevirtSession
	newLitevirtSession = func(ctx context.Context, _ grpc.ClientConnInterface, _ string) (litevirtSession, error) {
		console.ctx = ctx
		return console, nil
	}
	defer func() { newLitevirtSession = orig }()
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"lab"}`, tenantHeaders("admin", "acme"))
	said := decode(t, rec.Body.Bytes())
	if rec.Code != want.Status || !reflect.DeepEqual(said, want.Response) {
		t.Errorf("%d %v, want %d %v", rec.Code, said, want.Status, want.Response)
	}
	if open := console.ctx.Err() == nil; open != want.ConsoleOpen {
		t.Errorf("open: %v", open)
	}
	if attached := ts.hub.Registry.Console("w1") != nil; attached != want.AttachedAfterwards {
		t.Errorf("attached: %v", attached)
	}
}
