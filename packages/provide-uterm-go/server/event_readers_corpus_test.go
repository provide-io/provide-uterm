//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

type readEvent struct {
	Type string         `json:"type"`
	Data map[string]any `json:"data"`
}

type eventReaderCase struct {
	Name, Role string
	Pattern    *string
	Policy     map[string][]hub.RedactionRule
	Seen       []readEvent
}

// eventReader is one of the ways a session's events leave the server. publish
// puts the corpus's events on the session once the reader is there.
type eventReader func(t *testing.T, ts *testServer, as map[string]string, pattern string, publish func()) []readEvent

const eventSession = "w1"

func watchQuery(pattern string) string {
	return "?" + url.Values{"timeout_ms": {"300"}, "pattern": {pattern}}.Encode()
}

func readEvents(t *testing.T, raw any) []readEvent {
	t.Helper()
	text, err := json.Marshal(raw)
	if err != nil {
		t.Fatal(err)
	}
	out := []readEvent{}
	if err := json.Unmarshal(text, &out); err != nil {
		t.Fatal(err)
	}
	return out
}

func readRing(t *testing.T, ts *testServer, as map[string]string, _ string, publish func()) []readEvent {
	publish()
	var out []readEvent
	rec := ts.do("GET", "/api/sessions/w1/events", "", as)
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("ring: %d %s", rec.Code, rec.Body.String())
	}
	return out
}

// whenWatched runs publish once a reader is on the bus.
func whenWatched(ts *testServer, publish func()) {
	go func() {
		for ts.hub.EventBus().SubscriberCount(eventSession) == 0 {
			time.Sleep(time.Millisecond)
		}
		publish()
	}()
}

func readWatch(t *testing.T, ts *testServer, as map[string]string, pattern string, publish func()) []readEvent {
	whenWatched(ts, publish)
	rec := ts.do("GET", "/api/sessions/w1/events/watch"+watchQuery(pattern), "", as)
	body := decode(t, rec.Body.Bytes())
	if rec.Code != http.StatusOK || body["timed_out"] != true || body["dropped_count"] != 0.0 {
		t.Fatalf("watch: %d %s", rec.Code, rec.Body.String())
	}
	return readEvents(t, body["events"])
}

// readStream reads the SSE stream to its end, which the worker's leaving is.
func readStream(t *testing.T, ts *testServer, as map[string]string, pattern string, publish func()) []readEvent {
	whenWatched(ts, func() {
		publish()
		ts.hub.EventBus().CloseWorker(eventSession)
	})
	rec := ts.do("GET", "/api/sessions/w1/events/stream"+watchQuery(pattern), "", as)
	out := []readEvent{}
	for _, line := range strings.Split(rec.Body.String(), "\n") {
		text, isData := strings.CutPrefix(line, "data: ")
		if !isData || strings.Contains(text, "worker_disconnected") {
			continue
		}
		var event readEvent
		if err := json.Unmarshal([]byte(text), &event); err != nil {
			t.Fatal(err)
		}
		out = append(out, event)
	}
	return out
}

func readHijack(t *testing.T, ts *testServer, as map[string]string, _ string, publish func()) []readEvent {
	hijackID := acquireLease(t, ts, eventSession, adminHeaders())
	seq := decode(t, ts.do("GET", "/worker/w1/hijack/"+hijackID+"/events", "", adminHeaders()).Body.Bytes())["latest_seq"]
	publish()
	after, _ := json.Marshal(seq)
	rec := ts.do("GET", "/worker/w1/hijack/"+hijackID+"/events?after_seq="+string(after), "", as)
	if rec.Code != http.StatusOK {
		t.Fatalf("hijack events: %d %s", rec.Code, rec.Body.String())
	}
	events := readEvents(t, decode(t, rec.Body.Bytes())["events"])
	for _, event := range events {
		if number, numbered := event.Data["event_seq"].(float64); numbered {
			event.Data["event_seq"] = number - seq.(float64) // the lease was an event before them
		}
	}
	return events
}

// readWebhook registers an endpoint as the reader and collects what it is sent.
func readWebhook(t *testing.T, ts *testServer, as map[string]string, pattern string, publish func()) []readEvent {
	received := make(chan readEvent, 16)
	hook := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		text, _ := io.ReadAll(r.Body)
		var body struct{ Event readEvent }
		_ = json.Unmarshal(text, &body)
		received <- body.Event
	}))
	defer hook.Close()
	request, _ := json.Marshal(map[string]any{"url": hook.URL, "pattern": pattern})
	if as["X-Role"] == "viewer" {
		// No viewer may register one here; what its view hides is replayed anyway.
		viewer := &browserConn{principal: &serverauth.Principal{SubjectID: "v", Roles: serverauth.NewSet("viewer")}}
		var filter *string
		if pattern != "" {
			filter = &pattern
		}
		view, err := ts.hub.Router.EventView(context.Background(), eventSession, viewer, filter)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := ts.srv.deps.Webhooks.Register(eventSession, hook.URL, nil, pattern, "", view); err != nil {
			t.Fatal(err)
		}
	} else if rec := ts.do("POST", "/api/sessions/w1/webhooks", string(request), as); rec.Code != http.StatusOK {
		t.Fatalf("register: %d %s", rec.Code, rec.Body.String())
	}
	publish()
	out := []readEvent{}
	for {
		select {
		case event := <-received:
			out = append(out, event)
		case <-time.After(300 * time.Millisecond):
			return out
		}
	}
}

// eventServer is a server whose sessions' events pass gate, with webhooks on.
func eventServer(t *testing.T, gate hub.OutputPolicyGate) *testServer {
	t.Helper()
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		bus := hub.NewEventBus(hub.EventBusOptions{})
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			Clock: deps.Clock, OutputPolicyGate: gate, EventBus: bus,
		})
		webhooks := NewWebhookRegistry(WebhookOptions{
			EventBus: bus, AllowLoopbackDestinations: true, RetryDelays: []time.Duration{}, Logger: quietLogger(),
		})
		t.Cleanup(webhooks.Shutdown)
		deps.Webhooks = webhooks
	})
	ts.setupWorker(t, eventSession)
	return ts
}

// TestEventReadersCorpus: whichever way a session's events leave the server,
// the output policy of the reader's role applies, and a pattern is matched
// against what the reader is shown, never against what is hidden from it.
func TestEventReadersCorpus(t *testing.T) {
	var corpus struct {
		Published []readEvent
		Cases     []eventReaderCase
	}
	decodeCorpus(t, "security_output", "event_readers", &corpus)
	readers := map[string]eventReader{
		"ring": readRing, "watch": readWatch, "stream": readStream, "hijack": readHijack, "webhook": readWebhook,
	}
	filtered := map[string]bool{"watch": true, "stream": true, "webhook": true}
	for _, row := range corpus.Cases {
		pattern := ""
		if row.Pattern != nil {
			pattern = *row.Pattern
		}
		for name, read := range readers {
			if pattern != "" && !filtered[name] {
				continue
			}
			t.Run(row.Name+"/"+name, func(t *testing.T) {
				var gate hub.OutputPolicyGate
				if row.Policy != nil {
					gate = roleGate{rules: row.Policy}
				}
				ts := eventServer(t, gate)
				// The session's owner, so that every role may also read the lease.
				headers := as("admin1", row.Role)
				got := read(t, ts, headers, pattern, func() {
					for _, event := range corpus.Published {
						if event.Type == "snapshot" {
							worker := ts.hub.Registry.Get(eventSession).WorkerWS
							ts.hub.CommitSnapshot(eventSession, worker, event.Data)
						} else if _, err := ts.hub.AppendEventData(context.Background(), eventSession, event.Type, event.Data); err != nil {
							t.Error(err)
						}
					}
				})
				if len(got) != len(row.Seen) || len(got) > 0 && !reflect.DeepEqual(got, row.Seen) {
					t.Errorf("got %v\nwant %v", got, row.Seen)
				}
			})
		}
	}
}

// TestEventReadersFailClosed: a policy that cannot be asked withholds the
// events from every reader, and the answer does not say why.
func TestEventReadersFailClosed(t *testing.T) {
	secret := func(ts *testServer) func() {
		return func() {
			_, _ = ts.hub.AppendEventData(context.Background(), eventSession, "term", map[string]any{"data": "SECRET"})
		}
	}
	broken := roleGate{err: errors.New("webhook down")}
	ts := eventServer(t, broken)
	hijackID := acquireLease(t, ts, eventSession, adminHeaders())
	secret(ts)()
	whenWatched(ts, secret(ts))
	for _, path := range []string{
		"/api/sessions/w1/events", "/api/sessions/w1/events/watch", "/worker/w1/hijack/" + hijackID + "/events",
	} {
		rec := ts.do("GET", path, "", adminHeaders())
		if rec.Code != http.StatusServiceUnavailable || decode(t, rec.Body.Bytes())["detail"] != outputPolicyUnavailable {
			t.Errorf("%s: %d %s", path, rec.Code, rec.Body.String())
		}
	}
	for name, read := range map[string]eventReader{"stream": readStream, "webhook": readWebhook} {
		ts := eventServer(t, broken)
		if got := read(t, ts, adminHeaders(), "", secret(ts)); len(got) != 0 {
			t.Errorf("%s: %v", name, got)
		}
	}
}

type nobodyKnown struct{}

func (nobodyKnown) ResolvePrincipal(context.Context, hub.BrowserConn) (any, error) {
	return nil, errors.New("directory down")
}

// A reader of whom nobody can say who they are gets no view, and so no events.
func TestEventReadersNeedAKnownStanding(t *testing.T) {
	bus := hub.NewEventBus(hub.EventBusOptions{})
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			Clock: deps.Clock, OutputPolicyGate: roleGate{}, IdentityProvider: nobodyKnown{}, EventBus: bus,
		})
	})
	rec := httptest.NewRecorder()
	source, ok := ts.srv.openEvents(rec, httptest.NewRequest(http.MethodGet, "/", http.NoBody), bus, eventSession, "", nil)
	if ok || source != nil || rec.Code != http.StatusServiceUnavailable || decode(t, rec.Body.Bytes())["detail"] != outputPolicyUnavailable {
		t.Errorf("%v %d %s", ok, rec.Code, rec.Body.String())
	}
	// The same for a filter that the webhooks take and the view does not.
	ts = newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, OutputPolicyGate: roleGate{}, EventBus: bus})
		deps.Webhooks = &fakeWebhooks{}
	})
	ts.reg.add(eventSession, "admin1", "public")
	rec = ts.do("POST", "/api/sessions/w1/webhooks", `{"url":"https://hook.example/in","pattern":"("}`, adminHeaders())
	if rec.Code != http.StatusServiceUnavailable {
		t.Errorf("%d %s", rec.Code, rec.Body.String())
	}
}

func appendTerms(ts *testServer, texts ...string) {
	for _, text := range texts {
		_, _ = ts.hub.AppendEventData(context.Background(), eventSession, "term", map[string]any{"data": text})
	}
}

// A long-poll ends early with the events it was asked for, or when the worker
// leaves; it is then not timed out.
func TestAWatchEndsBeforeItsTimeout(t *testing.T) {
	for name, row := range map[string]struct {
		publish func(ts *testServer)
		want    int
	}{
		"enough events": {func(ts *testServer) { appendTerms(ts, "a", "b", "c") }, 2},
		"worker left": {func(ts *testServer) {
			appendTerms(ts, "a")
			ts.hub.EventBus().CloseWorker(eventSession)
		}, 1},
	} {
		ts := eventServer(t, nil)
		whenWatched(ts, func() { row.publish(ts) })
		rec := ts.do("GET", "/api/sessions/w1/events/watch?timeout_ms=5000&max_events=2", "", adminHeaders())
		body := decode(t, rec.Body.Bytes())
		if got := readEvents(t, body["events"]); len(got) != row.want || body["timed_out"] != false {
			t.Errorf("%s: %s", name, rec.Body.String())
		}
	}
}

// Without a bus there is nothing to wait on: the ring answers at once.
func TestAWatchWithoutABusReadsTheRing(t *testing.T) {
	for _, row := range []struct {
		gate   hub.OutputPolicyGate
		status int
	}{{nil, http.StatusOK}, {roleGate{err: errors.New("down")}, http.StatusServiceUnavailable}} {
		ts := policyServer(t, row.gate)
		ts.setupWorker(t, eventSession)
		appendTerms(ts, "a", "b", "c")
		rec := ts.do("GET", "/api/sessions/w1/events/watch?timeout_ms=5000&max_events=2", "", adminHeaders())
		if rec.Code != row.status {
			t.Fatalf("%d %s", rec.Code, rec.Body.String())
		}
		if row.status == http.StatusOK && len(readEvents(t, decode(t, rec.Body.Bytes())["events"])) != 2 {
			t.Errorf("%s", rec.Body.String())
		}
	}
}
