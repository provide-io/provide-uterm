//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// runtimeRow is the status of a session in sessionruntime_golden.
type runtimeRow struct {
	Lifecycle string  `json:"lifecycle_state"`
	Connected bool    `json:"connected"`
	LastError *string `json:"last_error"`
	Stopped   bool    `json:"stopped_at_set"`
}

func runtimeCorpus(t *testing.T) map[string]json.RawMessage {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "sessionruntime_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var rows map[string]json.RawMessage
	if err := json.Unmarshal(raw, &rows); err != nil {
		t.Fatal(err)
	}
	return rows
}

// statusRow is the status of the session, for a comparison with a row.
func statusRow(t *testing.T, r *SessionRegistryImpl) string {
	t.Helper()
	status, err := r.GetSession(t.Context(), "s1")
	if err != nil {
		t.Fatal(err)
	}
	shown, _ := json.Marshal(runtimeRow{
		string(status.LifecycleState), status.Connected, status.LastError, status.StoppedAt != nil,
	})
	return string(shown)
}

// TestSessionRuntimeCorpus replays sessionruntime_golden: what the status of a session
// says from its creation to its end, whoever ends it.
func TestSessionRuntimeCorpus(t *testing.T) {
	rows := runtimeCorpus(t)
	var lifecycles []server.SessionLifecycleState
	if err := json.Unmarshal(rows["lifecycles"], &lifecycles); err != nil || len(lifecycles) != 4 {
		t.Fatalf("lifecycles: %v, %v", lifecycles, err)
	}
	check := func(r *SessionRegistryImpl, name string) {
		t.Helper()
		var want runtimeRow
		if err := json.Unmarshal(rows[name], &want); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		wanted, _ := json.Marshal(want)
		waitFor(t, name+": "+string(wanted), func() bool { return statusRow(t, r) == string(wanted) })
	}
	// session is the registry with the session, its hub, and what the hub is told.
	session := func(kind, hubURL string) *SessionRegistryImpl {
		r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
		if kind == "shell" {
			r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) {
				return newFakeConnector(), nil
			}
		}
		r.SetHubLink(t.Context(), hub.NewTermHub(hub.TermHubConfig{}), hubURL, "")
		r.seed(serverconfig.SessionDefinition{SessionID: "s1", ConnectorType: kind, InputMode: "open"})
		t.Cleanup(func() { r.Shutdown(context.Background()) })
		return r
	}
	start := func(r *SessionRegistryImpl) {
		t.Helper()
		if _, err := startSession(t.Context(), r, "s1"); err != nil {
			t.Fatal(err)
		}
	}
	const nobody = "http://127.0.0.1:1"
	r := session("shell", nobody)
	check(r, "initial")
	r.bridgeCtx = canceled() // The first attempt goes no further than to begin.
	start(r)
	check(r, "starting")
	start(r)
	check(r, "started_twice")
	if _, err := r.StopSession(t.Context(), "s1"); err != nil {
		t.Fatal(err)
	}
	check(r, "stopped")

	r = session("no-such-connector", nobody)
	start(r)
	check(r, "unsupported_connector")

	sink, url := newWorkerSink(t)
	r = session("shell", url)
	start(r)
	waitFor(t, "the worker", sink.helloed)
	e := r.entries["s1"]
	r.mu.Lock()
	link, conn := &hubLink{registry: r, entry: e, bridge: e.bridge}, e.conn.(*fakeConnector)
	r.mu.Unlock()
	check(r, "recovered")
	link.AttemptEnded(errors.New("the hub is away"))
	if status, _ := r.GetSession(t.Context(), "s1"); status.LifecycleState != server.LifecycleError || status.Connected {
		t.Errorf("between two attempts: %+v", status)
	}
	link.AttemptStarted()
	check(r, "reconnecting")
	_ = link.Connected()
	check(r, "recovered")
	conn.wire.hangUp()
	check(r, "upstream_ended")
	waitFor(t, "the connector's end", func() bool { return conn.Session() == nil })

	// What the bridge of an earlier run says later is not this session's.
	link.gaveUp(bridge.ErrUpstreamEnded)
	start(r)
	check(r, "recovered")
	link.AttemptEnded(errors.New("late"))
	link.gaveUp(bridge.ErrUpstreamEnded)
	check(r, "recovered")

	var code int
	if err := json.Unmarshal(rows["replaced_close_code"], &code); err != nil || code != bridge.WorkerReplacedCloseCode {
		t.Errorf("replaced_close_code: %d, %v", code, err)
	}
	r = session("shell", replacing(t))
	start(r)
	check(r, "replaced")
}

// replacing is a hub that has another worker as soon as there is one.
func replacing(t *testing.T) string {
	hub := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if c, err := websocket.Accept(w, r, nil); err == nil {
			_ = c.Close(bridge.WorkerReplacedCloseCode, bridge.WorkerReplacedReason)
		}
	}))
	t.Cleanup(hub.Close)
	return hub.URL
}

// canceled is a context that is over.
func canceled() context.Context {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	return ctx
}

// A session that has just ended, and whose bridge has not noticed, can be started anew.
func TestASessionThatHasEndedCanBeStarted(t *testing.T) {
	r, _ := hubLinkedRegistry(t)
	ctx := t.Context()
	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatal(err)
	}
	r.mu.Lock()
	first, old := r.entries["provide-shell"].bridge, r.entries["provide-shell"].conn.(*fakeConnector)
	r.mu.Unlock()
	_ = old.Session().Close(ctx)
	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatal(err)
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	e := r.entries["provide-shell"]
	if e.bridge == nil || e.bridge == first || e.conn == old || old.Session() != nil || !e.conn.IsConnected() {
		t.Errorf("the session runs on what had ended: %+v", e)
	}
}

// An error can quote what the connector was given.
func TestTheErrorOfASessionShowsNoSecret(t *testing.T) {
	if shown := shownError(errors.New("dial: Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789")); *shown ==
		"dial: Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789" {
		t.Error("shown as it is")
	}
}

// The last thing a program prints reaches the hub, whose last screen shows it.
func TestTheLastWordsOfAProgramReachTheHub(t *testing.T) {
	sink, url := newWorkerSink(t)
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	r.SetHubLink(t.Context(), hub.NewTermHub(hub.TermHubConfig{}), url, "")
	r.seed(serverconfig.SessionDefinition{
		SessionID: "s1", ConnectorType: "pty", InputMode: "open",
		ConnectorConfig: map[string]any{"command": "/bin/sh", "args": []any{"-c", "sleep 0.2; echo last words"}},
	})
	if _, err := startSession(t.Context(), r, "s1"); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "the end", func() bool {
		status, _ := r.GetSession(t.Context(), "s1")
		return status.LastError != nil && *status.LastError == bridge.ErrUpstreamEnded.Error()
	})
	sink.mu.Lock()
	defer sink.mu.Unlock()
	var last string
	for _, frame := range sink.ctrl {
		if frame["type"] == "snapshot" {
			last, _ = frame["screen"].(string)
			// False, which is no prompt either, is refused by the hub.
			if prompt, said := frame["prompt_detected"]; prompt != nil || !said {
				t.Errorf("prompt_detected: %v", prompt)
			}
		}
	}
	if !strings.Contains(last, "last words") {
		t.Errorf("the last screen: %q", last)
	}
	if (&sessionWorker{conn: &fakeConnector{}}).Ended() != nil {
		t.Error("a connector without a session does not say that it ended")
	}
}
