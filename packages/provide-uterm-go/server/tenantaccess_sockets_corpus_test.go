//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// upgrade is headers as a handshake sends them.
func upgrade(headers map[string]string) http.Header {
	header := http.Header{}
	for name, value := range headers {
		header.Set(name, value)
	}
	return header
}

// helloTo is what the terminal of a session begins with for somebody: their role and
// whether they are shown who is there, the code and reason that it is closed with, or the
// answer that opens none.
func helloTo(t *testing.T, base, id string, who map[string]string) map[string]any {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	conn, answer, err := websocket.Dial(ctx, base+"/ws/browser/"+id+"/term", &websocket.DialOptions{HTTPHeader: upgrade(who)})
	if err != nil {
		return unopened(t, answer)
	}
	browser := newBrowserClient(ctx, conn)
	defer func() { _ = browser.conn.CloseNow() }()
	for {
		select {
		case frame := <-browser.frames:
			if frame["type"] == "hello" {
				presence, _ := frame["presence_enabled"].(bool)
				return map[string]any{"role": frame["role"], "presence": presence}
			}
		case <-browser.ended:
			var end websocket.CloseError
			if !errors.As(browser.end, &end) {
				t.Fatal(browser.end)
			}
			return map[string]any{"code": float64(end.Code), "reason": end.Reason}
		}
	}
}

// unopened is the answer to a handshake that opened no socket.
func unopened(t *testing.T, answer *http.Response) map[string]any {
	t.Helper()
	body, err := io.ReadAll(answer.Body)
	if err != nil {
		t.Fatal(err)
	}
	return map[string]any{"status": float64(answer.StatusCode), "body": strings.TrimSpace(string(body))}
}

// worked gives a session a worker.
func (ts *testServer) worked(t *testing.T, id string) {
	t.Helper()
	if _, err := ts.hub.RegisterWorker(context.Background(), id, &fakeWorkerWS{}); err != nil {
		t.Fatal(err)
	}
	if _, _, err := ts.hub.SetInputMode(context.Background(), id, "hijack"); err != nil {
		t.Fatal(err)
	}
}

func TestTenantSocketsCorpus(t *testing.T) {
	var sockets []struct {
		Path    string
		Answers map[string]map[string]map[string]any
	}
	decodeCorpus(t, "tenantaccess", "sockets", &sockets)
	people := tenantPeople(t)
	for _, socket := range sockets {
		ts := tenantServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, Logger: deps.Logger, WorkerToken: new("every worker's")})
		})
		base, stop := wsServer(t, ts)
		defer stop()
		for id, answers := range socket.Answers {
			ts.worked(t, id)
			for name, want := range answers {
				var got map[string]any
				switch path := strings.Replace(socket.Path, "{worker_id}", id, 1); {
				case strings.HasSuffix(path, "/vnc"):
					code, reason := endOfVnc(t, base, vncPath(id, leaseNobodyHas, ""), people[name])
					got = map[string]any{"code": float64(code), "reason": reason}
				case strings.HasPrefix(path, "/ws/browser/"):
					got = helloTo(t, base, id, people[name])
				default:
					conn, answer, err := websocket.Dial(t.Context(), base+path, &websocket.DialOptions{HTTPHeader: upgrade(people[name])})
					if err == nil {
						_ = conn.CloseNow()
						t.Fatalf("%s opens %s", name, path)
					}
					got = unopened(t, answer)
				}
				if !reflect.DeepEqual(got, want) {
					t.Errorf("%s at %s of %s: %v, want %v", name, socket.Path, id, got, want)
				}
			}
		}
	}
}

func TestTenantAdhocCorpus(t *testing.T) {
	var adhoc map[string]map[string]any
	decodeCorpus(t, "tenantaccess", "adhoc", &adhoc)
	people := tenantPeople(t)
	for observers, roles := range adhoc {
		ts := tenantServer(t, func(cfg *serverconfig.UtermServerConfig, _ *Deps) {
			cfg.Auth.AllowAdhocBrowserObservers = observers == "true"
		})
		base, stop := wsServer(t, ts)
		defer stop()
		ts.worked(t, "adhoc")
		for name, want := range roles {
			if got := helloTo(t, base, "adhoc", people[name])["role"]; got != want {
				t.Errorf("with observers %s, %s is %v, want %v", observers, name, got, want)
			}
		}
	}
}

func TestTenantConnectionsCorpus(t *testing.T) {
	var rows []struct {
		First, Second string
		Refused       bool
	}
	decodeCorpus(t, "tenantaccess", "connections", &rows)
	people := tenantPeople(t)
	for _, row := range rows {
		ts := tenantServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, Logger: deps.Logger, MaxConnectionsPerPrincipal: 1})
		})
		base, stop := wsServer(t, ts)
		defer stop()
		first := dialBrowserWithHeaders(t, t.Context(), base+"/ws/browser/acmes-public/term", upgrade(people[row.First]))
		first.joined(t, t.Context())
		if _, refused := helloTo(t, base, "acmes-public", people[row.Second])["code"]; refused != row.Refused {
			t.Errorf("%s after %s: refused %v, want %v", row.Second, row.First, refused, row.Refused)
		}
		_ = first.conn.CloseNow()
	}
}

func TestTenantFramesCorpus(t *testing.T) {
	var frames map[string]bool
	decodeCorpus(t, "tenantaccess", "frames", &frames)
	people := tenantPeople(t)
	ts := tenantServer(t, nil)
	base, stop := wsServer(t, ts)
	defer stop()
	ts.worked(t, "acmes-public")
	insider := dialBrowserWithHeaders(t, t.Context(), base+"/ws/browser/acmes-public/term", upgrade(people["alice of acme"]))
	outsider := dialBrowserWithHeaders(t, t.Context(), base+"/ws/browser/acmes-public/term", upgrade(people[stranger]))
	insider.joined(t, t.Context())
	// What whoever only watches says of themselves reaches nobody.
	outsider.send(t, t.Context(), map[string]any{"type": "queued_input", "keys": "x", "of": "them"})
	outsider.joined(t, t.Context())
	if err := ts.hub.Broadcast(t.Context(), "acmes-public", map[string]any{"type": "the_end"}); err != nil {
		t.Fatal(err)
	}
	if first := insider.waitFrameWhere(t, "", 5*time.Second, func(frame map[string]any) bool {
		return frame["type"] == "the_end" || strings.HasPrefix(fmt.Sprint(frame["type"]), "presence_update")
	}); first["type"] != "the_end" {
		t.Errorf("an insider is told %v", first)
	}
	for kind, shown := range frames {
		for _, one := range []string{kind, "the_end"} {
			if err := ts.hub.Broadcast(t.Context(), "acmes-public", map[string]any{"type": one, "screen": "", "cols": 80, "rows": 25, "of": kind}); err != nil {
				t.Fatal(err)
			}
		}
		for name, browser := range map[string]*browserClient{"alice of acme": insider, stranger: outsider} {
			got := false
			for {
				frame := browser.waitFrameWhere(t, "", 5*time.Second, func(frame map[string]any) bool { return frame["of"] == kind })
				if frame["type"] == "the_end" {
					break
				}
				got = true
			}
			if want := shown || browser == insider; got != want {
				t.Errorf("%s is shown a %s: %v, want %v", name, kind, got, want)
			}
		}
	}
}

func TestTenantEventsCorpus(t *testing.T) {
	var corpus struct {
		SessionID string `json:"session_id"`
		Insiders  []string
		Written   []struct {
			Type     string
			Data     map[string]any
			Watching map[string]any
		}
	}
	decodeCorpus(t, "tenantaccess", "events", &corpus)
	people := tenantPeople(t)
	if len(corpus.Written) == 0 {
		t.Fatal("nothing is written")
	}
	at := "/api/sessions/" + corpus.SessionID + "/events"
	for _, name := range asking(people) {
		inside := slices.Contains(corpus.Insiders, name)
		want := []map[string]any{}
		for _, one := range corpus.Written {
			data := one.Watching
			if inside {
				data = one.Data
			}
			if data != nil {
				want = append(want, map[string]any{"type": one.Type, "data": data})
			}
		}
		plain := func(events []any) []map[string]any {
			got := []map[string]any{}
			for _, event := range events {
				event, _ := event.(map[string]any)
				got = append(got, map[string]any{"type": event["type"], "data": event["data"]})
			}
			return got
		}
		ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{
				Clock: deps.Clock, Logger: deps.Logger, EventBus: hub.NewEventBus(hub.EventBusOptions{}), AllowWorkersWithoutToken: true,
			})
		})
		ts.reg.add(corpus.SessionID, "alice", "public")
		ts.reg.inTenant(corpus.SessionID, new("acme"))
		if _, err := ts.hub.RegisterWorker(context.Background(), corpus.SessionID, &fakeWorkerWS{}); err != nil {
			t.Fatal(err)
		}
		watched := make(chan []any, 1)
		go func() {
			answer := ts.do("GET", fmt.Sprintf("%s/watch?max_events=%d", at, len(want)), "", people[name])
			var said map[string]any
			_ = json.Unmarshal(answer.Body.Bytes(), &said)
			events, _ := said["events"].([]any)
			watched <- events
		}()
		waitUntil(t, 5*time.Second, func() bool { return ts.hub.EventBus().SubscriberCount(corpus.SessionID) == 1 })
		for _, one := range corpus.Written {
			if _, err := ts.hub.AppendEventData(context.Background(), corpus.SessionID, one.Type, one.Data); err != nil {
				t.Fatal(err)
			}
		}
		if got := plain(<-watched); !reflect.DeepEqual(got, want) {
			t.Errorf("%s waits for\n%v, want\n%v", name, got, want)
		}
		var listed []any
		_ = json.Unmarshal(ts.do("GET", at, "", people[name]).Body.Bytes(), &listed)
		if got := plain(listed); !reflect.DeepEqual(got, want) {
			t.Errorf("%s reads\n%v, want\n%v", name, got, want)
		}
	}
}

func TestTenantApprovalsCorpus(t *testing.T) {
	var corpus struct {
		Waiting map[string][]string
		People  map[string]struct {
			Sees    any
			Rejects map[string]any
		}
	}
	decodeCorpus(t, "tenantaccess", "approvals", &corpus)
	people := tenantPeople(t)
	if len(corpus.People) == 0 {
		t.Fatal("nobody is asked")
	}
	for name, want := range corpus.People {
		ts := tenantServer(t, nil)
		for id, sessions := range corpus.Waiting {
			request := &hub.ApprovalRequest{
				ID: id, SubmitterID: "alice", SubmitterTenantID: new("acme"), Command: "reboot", Status: hub.ApprovalPending,
				CreatedAt: ts.srv.clock.Wall(), ExpiresAt: ts.srv.clock.Wall() + 60, WorkerID: sessions[0],
			}
			if len(sessions) > 1 {
				request.WorkerID, request.IsFanout, request.WorkerIDs = "", true, sessions
			}
			ts.hub.Approvals.Add(request)
		}
		var sees any = "refused"
		if answer := ts.do("GET", "/api/approvals", "", people[name]); answer.Code != http.StatusForbidden {
			var listed []struct{ ID string }
			_ = json.Unmarshal(answer.Body.Bytes(), &listed)
			ids := []string{}
			for _, one := range listed {
				ids = append(ids, one.ID)
			}
			slices.Sort(ids)
			all := []any{}
			for _, id := range ids {
				all = append(all, id)
			}
			sees = all
		}
		if !reflect.DeepEqual(sees, want.Sees) {
			t.Errorf("%s sees %v, want %v", name, sees, want.Sees)
		}
		reject := func(id string) answered {
			path := "/api/approvals/" + strings.ReplaceAll(id, " ", "%20") + "/reject"
			return ts.answered("POST", path, nil, id, people[name])
		}
		unknown := reject("unknown")
		for id := range corpus.Waiting {
			var got any = "refused"
			if answer := reject(id); answer.status != http.StatusForbidden {
				got = answer.said(unknown)
			}
			if letIn(got) != letIn(want.Rejects[id]) {
				t.Errorf("%s rejects %q: %v, want %v", name, id, got, want.Rejects[id])
			}
		}
	}
}

func TestTenantGroupsCorpus(t *testing.T) {
	var corpus struct {
		Made []struct {
			By      string
			Error   *string
			Members []string
			Status  int
		}
		Seen map[string]struct {
			Lists                  bool
			Sends, Grants, Deletes int
		}
	}
	decodeCorpus(t, "tenantaccess", "groups", &corpus)
	people := tenantPeople(t)
	if len(corpus.Made) == 0 || len(corpus.Seen) == 0 {
		t.Fatal("no rows")
	}
	const groups = "/api/fanout/groups"
	for _, row := range corpus.Made {
		body, _ := json.Marshal(map[string]any{"name": "g", "worker_ids": row.Members})
		answer := tenantServer(t, nil).do("POST", groups, string(body), people[row.By])
		said, _ := decode(t, answer.Body.Bytes())["error"].(string)
		if answer.Code != row.Status || row.Error != nil && said != *row.Error || row.Error == nil && said != "" {
			t.Errorf("%s of %v: %d %q, want %+v", row.By, row.Members, answer.Code, said, row)
		}
	}
	for name, want := range corpus.Seen {
		ts := tenantServer(t, nil)
		boss, who := people["boss of acme"], people[name]
		id, _ := decode(t, ts.do("POST", groups, `{"name":"g","worker_ids":["acmes-private"]}`, boss).Body.Bytes())["group_id"].(string)
		at := groups + "/" + id
		if granted := ts.do("POST", at+"/grants", `{"grantee":"ann"}`, boss); granted.Code != http.StatusNoContent {
			t.Fatalf("%d %s", granted.Code, granted.Body)
		}
		got := want
		got.Lists = strings.Contains(ts.do("GET", groups, "", who).Body.String(), id)
		got.Sends = ts.do("POST", at+"/send", `{"data":"x"}`, who).Code
		got.Grants = ts.do("POST", at+"/grants", `{"grantee":"eve"}`, who).Code
		got.Deletes = ts.do("DELETE", at, "", who).Code
		if got != want {
			t.Errorf("%s: %+v, want %+v", name, got, want)
		}
	}
}

func TestTenantLeasesCorpus(t *testing.T) {
	var rows []struct {
		HeldBy     string `json:"held_by"`
		ReleasedBy string `json:"released_by"`
		Link       bool
		Status     int
	}
	decodeCorpus(t, "tenantaccess", "leases", &rows)
	people := tenantPeople(t)
	for _, row := range rows {
		ts := tenantServer(t, nil)
		ts.worked(t, "acmes-private")
		ts.srv.deps.TunnelStore.PutToken("acmes-private", tunnel.TokenRecord{ControlTokenHash: tunnel.HashToken("control"), ExpiresAt: farFuture})
		who := func(name string, link bool) map[string]string {
			headers := map[string]string{}
			for header, value := range people[name] {
				headers[header] = value
			}
			if link {
				headers["Cookie"] = "uterm_tunnel_acmes-private=control"
			}
			return headers
		}
		lease := acquireLease(t, ts, "acmes-private", who(row.HeldBy, row.HeldBy == "alice of globex"))
		released := ts.do("POST", "/worker/acmes-private/hijack/"+lease+"/release", "", who(row.ReleasedBy, row.Link))
		if released.Code != row.Status {
			t.Errorf("%s ends the one of %s (link %v): %d %s, want %d", row.ReleasedBy, row.HeldBy, row.Link, released.Code, released.Body, row.Status)
		}
	}
}

// undecided is a policy service that is asked and does not answer.
type undecided struct {
	serverauth.LocalAuthorizationProvider
	answered chan struct{}
}

func (u undecided) CanReadSession(*serverauth.Principal, *serverconfig.SessionDefinition) bool {
	<-u.answered
	return true
}

// TestATerminalOfWhichNobodyCanSayWhoseItIs: that may be another by the next time, so it
// is no 403, after which nobody would ask again.
func TestATerminalOfWhichNobodyCanSayWhoseItIs(t *testing.T) {
	limit := roleLimit
	roleLimit = 10 * time.Millisecond
	t.Cleanup(func() { roleLimit = limit })
	service := undecided{answered: make(chan struct{})}
	defer close(service.answered)
	ts := tenantServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Authz = serverauth.NewAuthorizationServiceWith(service)
	})
	base, stop := wsServer(t, ts)
	defer stop()
	got := helloTo(t, base, "acmes-public", tenantPeople(t)["alice of acme"])
	want := map[string]any{"status": 503.0, "body": `{"detail":"browser role resolution failed"}`}
	if !reflect.DeepEqual(got, want) {
		t.Errorf("%v, want %v", got, want)
	}
	if timeouts := ts.metrics.Snapshot()["browser_role_resolution_timeout"]; timeouts != 1 {
		t.Errorf("counted %v times", timeouts)
	}
}
