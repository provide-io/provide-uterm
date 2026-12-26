//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// gatewaySession is a session of the corpus.
type gatewaySession struct {
	ID          string `json:"session_id"`
	DisplayName string `json:"display_name"`
	Visibility  string
	Owner       *string
	TenantID    *string `json:"tenant_id"`
}

// gatewayStep is one request to a server with SSH gateways, or time that passes.
type gatewayStep struct {
	What          string
	At            float64
	Authorization []string
	Others        map[string]string
	Person        *struct {
		Subject, Role string
		Tenant        *string
	}
	Method, Path string
	Body         json.RawMessage
	Keep, Socket string
	Says         map[string]any
	Answer       map[string]any
	Closed       []struct {
		Socket string
		Code   int
		Reason string
	}
	Audit []map[string]any
}

func (step *gatewayStep) headers() http.Header {
	headers := http.Header{"Authorization": step.Authorization}
	if step.Body != nil {
		headers.Set("Content-Type", "application/json")
	}
	if who := step.Person; who != nil {
		headers.Set("X-Subject", who.Subject)
		headers.Set("X-Role", who.Role)
		if who.Tenant != nil {
			headers.Set("X-Tenant", *who.Tenant)
		}
	}
	for name, value := range step.Others {
		headers.Set(name, value)
	}
	return headers
}

// auditLines are the audit events in a log of JSON lines, without the caller's address.
func auditLines(t *testing.T, log []byte) []map[string]any {
	t.Helper()
	events := []map[string]any{}
	for line := range bytes.Lines(log) {
		event := decode(t, line)
		if event["msg"] != "audit_event" {
			continue
		}
		for _, name := range []string{"time", "level", "msg", "source_ip"} {
			delete(event, name)
		}
		events = append(events, event)
	}
	return events
}

// gatewayServer is a server of the corpus gatewaylogin.
func gatewayServer(
	t *testing.T, startedAt float64, auth map[string]any, sessions []gatewaySession, opt func(*serverconfig.UtermServerConfig, *Deps),
) (ts *testServer, clock *hub.ManualClock, log *bytes.Buffer) {
	t.Helper()
	clock, log = hub.NewManualClock(0), &bytes.Buffer{}
	ts = newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		cfg.Server.PublicBaseURL = "https://uterm.example.com"
		raw, _ := json.Marshal(auth)
		if err := json.Unmarshal(raw, &cfg.Auth); err != nil {
			t.Fatal(err)
		}
		deps.Clock, deps.Audit = clock, audit.NewTrail(slog.New(slog.NewJSONHandler(log, nil)))
		clock.SetWall(startedAt)
		if opt != nil {
			opt(cfg, deps)
		}
	})
	for _, one := range sessions {
		ts.reg.add(one.ID, "", one.Visibility)
		ts.reg.defs[one.ID].Owner, ts.reg.defs[one.ID].DisplayName = one.Owner, one.DisplayName
		ts.reg.inTenant(one.ID, one.TenantID)
	}
	return ts, clock, log
}

func TestGatewayLoginCorpus(t *testing.T) {
	var scenarios []struct {
		Name      string
		StartedAt float64 `json:"started_at"`
		Auth      map[string]any
		Sessions  []gatewaySession
		Steps     []gatewayStep
	}
	decodeCorpus(t, "gatewaylogin", "scenarios", &scenarios)
	for _, scenario := range scenarios {
		t.Run(scenario.Name, func(t *testing.T) {
			ts, clock, log := gatewayServer(t, scenario.StartedAt, scenario.Auth, scenario.Sessions, nil)
			httpSrv := httptest.NewServer(ts.srv.Handler())
			defer httpSrv.Close()
			ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
			defer cancel()
			kept := map[string]*browserClient{}
			for number, step := range scenario.Steps {
				clock.SetWall(step.At)
				log.Reset()
				var answer map[string]any
				switch {
				case step.Says != nil:
					kept[step.Socket].send(t, ctx, step.Says)
					answer = kept[step.Socket].waitFrame(t, "error", 5*time.Second)
				case step.Method == "WS":
					var socket *browserClient
					if answer, socket = openAsSaid(t, ctx, httpSrv.URL, &step); step.Keep != "" {
						kept[step.Keep] = socket
					}
				case step.Method != "":
					answer = askAsSaid(t, ctx, httpSrv.URL, &step)
				}
				if !reflect.DeepEqual(answer, step.Answer) {
					t.Errorf("%d, %s: answered %v\nwant %v", number, step.What, answer, step.Answer)
				}
				if ts.srv.logins != nil {
					if err := ts.srv.logins.Recheck(ctx); err != nil {
						t.Fatal(err)
					}
				}
				for _, closed := range step.Closed {
					socket := kept[closed.Socket]
					<-socket.ended
					var end websocket.CloseError
					if !errors.As(socket.end, &end) || int(end.Code) != closed.Code || end.Reason != closed.Reason {
						t.Errorf("%d, %s: %s ended with %v, want %d %q", number, step.What, closed.Socket, socket.end, closed.Code, closed.Reason)
					}
				}
				for _, event := range step.Audit {
					if _, said := event["session_tenant_id"]; !said {
						event["session_tenant_id"] = nil // which there is no session for
					}
					// The log has the whole of no fingerprint.
					detail, _ := event["detail"].(map[string]any)
					if whole, ok := detail["fingerprint"].(string); ok {
						detail["fingerprint"] = audit.LegibleFingerprints(whole)
					}
				}
				if events := auditLines(t, log.Bytes()); !reflect.DeepEqual(events, step.Audit) {
					t.Errorf("%d, %s: wrote %v\nwant %v", number, step.What, events, step.Audit)
				}
			}
		})
	}
}

func askAsSaid(t *testing.T, ctx context.Context, url string, step *gatewayStep) map[string]any {
	t.Helper()
	request, err := http.NewRequestWithContext(ctx, step.Method, url+step.Path, bytes.NewReader(step.Body))
	if err != nil {
		t.Fatal(err)
	}
	request.Header = step.headers()
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = response.Body.Close() }()
	var body any
	if err := json.NewDecoder(response.Body).Decode(&body); err != nil {
		t.Fatal(err)
	}
	return map[string]any{"status": float64(response.StatusCode), "body": body}
}

// openAsSaid opens the socket of step. This server refuses whoever may not have the
// session before it opens, where the reference closes it.
func openAsSaid(t *testing.T, ctx context.Context, url string, step *gatewayStep) (map[string]any, *browserClient) {
	t.Helper()
	conn, response, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(url, "http")+step.Path,
		&websocket.DialOptions{HTTPHeader: step.headers()})
	if err != nil {
		if response.StatusCode == http.StatusForbidden {
			return map[string]any{"code": 1008.0, "reason": "insufficient privileges"}, nil
		}
		return map[string]any{"refused": float64(response.StatusCode)}, nil
	}
	socket := newBrowserClient(ctx, conn)
	answer := map[string]any{"role": socket.waitFrame(t, "hello", 5*time.Second)["role"]}
	if step.Keep == "" {
		_ = conn.Close(websocket.StatusNormalClosure, "")
	}
	return answer, socket
}
