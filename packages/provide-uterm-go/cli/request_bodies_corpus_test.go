//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/capturestate"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// asked is a request of the corpus, and what is said to it.
type asked struct {
	Method, Path string
	Status       int
	Detail       *string
}

// bodiesServer is the server of the corpus requestbodies: the session s1 with a worker
// and a console, and one that has ended.
func bodiesServer(t *testing.T, ask func(*provenServer)) {
	t.Helper()
	dir := filepath.Join(t.TempDir(), "state") // which the server wants to have to itself
	const ended = "pam-bob-capture-4-10"
	kept := capturestate.New(dir, false, 7, 100, slog.New(slog.DiscardHandler))
	kept.Track(serverconfig.SessionDefinition{
		SessionID: ended, DisplayName: ended, ConnectorType: "pty_capture", InputMode: "open", Visibility: "public",
		ConnectorConfig: map[string]any{"socket_path": "/run/uterm-capture/s.sock"}, Tags: []string{},
		Owner: new("bob"), TenantID: new("acme"), CreatedAt: time.Now().UTC(), KeystrokeQueue: "display",
	}, "i")
	kept.SaveScreen(ended, "x", 80, 25, nil)
	kept.End(ended)
	proof{ask: func(s *provenServer) any {
		worker := s.worker("s1")
		defer func() { _ = worker.CloseNow() }()
		if !s.hub.Registry.AttachConsole("s1", console{gui.NewMemoryGraphicalSession(6, 4)}, nil) {
			t.Fatal("not attached")
		}
		ask(s)
		return nil
	}}.answer(t, document{
		"auth": document{"mode": "jwt", "jwt_public_key_pem": proofKey, "jwt_algorithms": []any{"HS256"},
			"worker_bearer_token": proofKey, "api_keys_enabled": true},
		"sessions":            []any{document{"session_id": "s1", "connector_type": "shell", "auto_start": false, "tenant_id": "acme"}},
		"session_persistence": document{"previous_keep_days": 7, "state_dir": dir},
	})
}

// console is one that can be closed.
type console struct{ gui.GraphicalSession }

func (console) Close() error { return nil }

// is sends body to s, as header says, and compares the answer.
func (row asked) is(s *provenServer, name string, header map[string]string, body []byte) {
	s.Helper()
	admin := document{"sub": "alice", "roles": "admin", "tenant_id": "acme"}
	path := row.Path
	// What has to be there before a route can be asked, by its place in the path.
	for place, made := range map[string]struct {
		path, key string
		body      document
	}{
		"{profile}": {"/api/profiles", "profile_id", document{"name": "p", "connector_type": "shell"}},
		"{group}":   {"/api/fanout/groups", "group_id", document{"name": "g", "worker_ids": []any{"s1"}}},
		"{target}":  {"/api/graphical-targets", "target_id", document{"display_name": "t", "endpoint": "192.0.2.1:5900"}},
		"{lease}":   {"/worker/s1/hijack/acquire", "hijack_id", document{}},
	} {
		if strings.Contains(path, place) {
			id, _ := s.do(ask{path: made.path, claims: admin, body: made.body}).object[made.key].(string)
			path = strings.Replace(path, place, id, 1)
		}
	}
	got := s.do(ask{method: row.Method, path: path, claims: admin, header: header, body: body})
	said, _ := got.object["detail"].(string)
	if said == "" {
		said, _ = got.object["error"].(string)
	}
	said = strings.Replace(said, "'boom', 'none', ", "", 1) // which only these tests know
	if got.status != row.Status || row.Detail != nil && said != *row.Detail {
		want := "anything"
		if row.Detail != nil {
			want = *row.Detail
		}
		s.Errorf("%s %s, %s: %d %.200s, want %d %s", row.Method, row.Path, name, got.status, got.body, row.Status, want)
	}
}

// TestRequestBodiesCorpus replays requestbodies_golden.json: what each route that takes
// a body answers to one it can read and to one it cannot, without what it needs, and at
// the ends of what it takes. A server of its own hears each.
func TestRequestBodiesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "requestbodies_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Bodies []struct {
			Name       string
			Body, Type *string
		}
		Routes []struct {
			Method, Path string
			Good         document
			Statuses     []int
			Details      []*string
		}
		Needed []struct {
			asked
			Body document
		}
		Limits []struct {
			asked
			Others document
			Field  string
			Value  any
			Of     string
			Count  *int
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil ||
		min(len(corpus.Bodies), len(corpus.Routes), len(corpus.Needed), len(corpus.Limits)) == 0 {
		t.Fatalf("%d bodies, %d routes, %d needed, %d limits, %v",
			len(corpus.Bodies), len(corpus.Routes), len(corpus.Needed), len(corpus.Limits), err)
	}
	for _, route := range corpus.Routes {
		for i, body := range corpus.Bodies {
			var sent []byte
			switch {
			case body.Body == nil:
			case *body.Body == "@good":
				sent, _ = json.Marshal(route.Good)
			default:
				sent, _ = hex.DecodeString(*body.Body)
			}
			header := map[string]string{}
			if body.Type != nil {
				header["Content-Type"] = *body.Type
			}
			bodiesServer(t, func(s *provenServer) {
				asked{route.Method, route.Path, route.Statuses[i], route.Details[i]}.is(s, body.Name, header, sent)
			})
		}
	}
	typed := map[string]string{"Content-Type": "application/json"}
	for _, row := range corpus.Needed {
		body, _ := json.Marshal(row.Body)
		bodiesServer(t, func(s *provenServer) { row.is(s, string(body), typed, body) })
	}
	for _, row := range corpus.Limits {
		value := row.Value
		if row.Count != nil {
			value = strings.Repeat(row.Of, *row.Count)
		}
		body, _ := json.Marshal(over(row.Others, document{row.Field: value}))
		bodiesServer(t, func(s *provenServer) { row.is(s, fmt.Sprintf("%.80s (%d bytes)", body, len(body)), typed, body) })
	}
}
