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
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// The webhooks of a session go when it does: a later one of the same name, which
// may be somebody else's, neither lists them nor sends them its events.
func TestADeletedSessionTakesItsWebhooksAlong(t *testing.T) {
	received := make(chan struct{}, 8)
	endpoint := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { received <- struct{}{} }))
	defer endpoint.Close()
	var deps server.Deps
	_, err := buildServerFromConfig(t.Context(), buildFailureConfig(), "", func(s *buildSeams) {
		s.newServer = func(d server.Deps) (*server.Server, error) {
			deps = d
			return nil, errResidual
		}
	})
	if !errors.Is(err, errResidual) {
		t.Fatal(err)
	}
	webhooks := deps.Webhooks.(*server.WebhookRegistry)
	defer webhooks.Shutdown()
	ctx := context.Background()
	create := func(id string) {
		t.Helper()
		if _, err := deps.Registry.CreateSession(ctx, map[string]any{"session_id": id}); err != nil {
			t.Fatal(err)
		}
		if _, err := webhooks.Register(id, endpoint.URL, nil, "", "", nil); err != nil {
			t.Fatal(err)
		}
	}
	create("gone")
	create("stays")
	before, _ := deps.Registry.GetDefinition(ctx, "gone")
	if err := deps.Registry.DeleteSession(ctx, "gone"); err != nil {
		t.Fatal(err)
	}
	if _, err := deps.Registry.CreateSession(ctx, map[string]any{"session_id": "gone"}); err != nil {
		t.Fatal(err)
	}
	// What tells a registration that overlaps the deletion that it is another one.
	if after, _ := deps.Registry.GetDefinition(ctx, "gone"); after.CreatedAt.Equal(before.CreatedAt) {
		t.Error("two sessions of one name were created at the same time")
	}
	if left := webhooks.ListWebhooks("gone"); len(left) != 0 {
		t.Errorf("the next session of the name has %v", left)
	}
	if left := webhooks.ListWebhooks("stays"); len(left) != 1 {
		t.Errorf("another session has %v", left)
	}
	deps.Hub.EventBus().Enqueue("gone", map[string]any{"type": "term", "data": map[string]any{"data": "hers"}})
	select {
	case <-received:
		t.Error("the endpoint got an event of the next session of the name")
	case <-time.After(300 * time.Millisecond):
	}
	deps.Hub.EventBus().Enqueue("stays", map[string]any{"type": "term", "data": map[string]any{"data": "his"}})
	select {
	case <-received:
	case <-time.After(5 * time.Second):
		t.Error("the webhook of the other session is dead")
	}
}

// meddled is a webhook registry during whose registrations something happens.
type meddled struct {
	server.WebhookManager
	during func()
}

func (m *meddled) Register(id, url string, kinds []string, pattern, secret string, view *hub.EventView) (map[string]any, error) {
	m.during()
	return m.WebhookManager.Register(id, url, kinds, pattern, secret, view)
}

// TestWebhookLifetimeCorpus replays reports_golden.json § webhook_lifetime: a
// webhook is its session's, and not the next one's that takes the id.
func TestWebhookLifetimeCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "reports_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Delivered, Meanwhile []string
			Listed, Registered   int
			When                 string
		} `json:"webhook_lifetime"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	session := document{"session_id": "s1", "connector_type": "shell", "auto_start": false}
	for _, row := range corpus.Rows {
		hooks := &meddled{during: func() {}}
		proof{seam: func(deps *server.Deps) {
			hooks.WebhookManager = deps.Webhooks
			deps.Webhooks = hooks
		}, ask: func(s *provenServer) any {
			happen := func() {
				for _, step := range row.Meanwhile {
					answer := s.do(map[string]ask{
						"delete":     {method: http.MethodDelete, path: sessionsPath + "/s1"},
						"delete all": {method: http.MethodDelete, path: sessionsPath, body: document{"filter": document{}}},
						"create":     {path: sessionsPath, body: session},
					}[step])
					if answer.status != http.StatusOK {
						t.Fatalf("%s: %d %s", step, answer.status, answer.body)
					}
				}
			}
			if row.When == "during" {
				hooks.during = happen
			}
			hook := newEndpoint(t, says{})
			answer := s.do(ask{path: sessionsPath + "/s1/webhooks", body: document{"url": hook.URL, "event_types": []any{"snapshot"}}})
			if row.When == "after" {
				happen()
			}
			s.hub.EventBus().Enqueue("s1", document{"type": "snapshot", "data": document{"screen": "the next user's"}})
			delivered := []string{}
			limit := aWhile
			if len(row.Delivered) > 0 {
				limit = patience
			}
			hook.called(limit, func(one received) bool {
				delivered = append(delivered, one.object["event"].(document)["data"].(document)["screen"].(string))
				return true
			})
			if listed := len(hooks.ListWebhooks("s1")); answer.status != row.Registered || listed != row.Listed || !reflect.DeepEqual(delivered, row.Delivered) {
				t.Errorf("%s %v: answered %d, %d listed, %v delivered, want %+v", row.When, row.Meanwhile, answer.status, listed, delivered, row)
			}
			return nil
		}}.answer(t, document{"sessions": []any{session}, "webhooks": document{"allow_loopback_destinations": true}})
	}
}

// idleWorker is a worker that only is there, and is not another one.
type idleWorker struct{ _ byte }

func (*idleWorker) SendText(context.Context, string) error { return nil }

// screens are the ones that the endpoint was told of, in their order.
func (e *endpoint) screens() []string {
	e.mu.Lock()
	defer e.mu.Unlock()
	told := []string{}
	for _, one := range e.seen {
		if event := one.object["event"].(document); event["type"] == "snapshot" {
			told = append(told, event["data"].(document)["screen"].(string))
		}
	}
	return told
}

// TestWebhookLivesCorpus replays sessionwebhooks_golden § lives: a webhook is its
// session's, whichever worker the events come from.
func TestWebhookLivesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "sessionwebhooks_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Lives []struct {
			Name       string
			EventTypes any `json:"event_types"`
			Steps      []string
			Delivered  []string
			Listed     bool
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Lives) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Lives), err)
	}
	for _, row := range corpus.Lives {
		proof{ask: func(s *provenServer) any {
			ctx, hook := t.Context(), newEndpoint(t, says{})
			register := func() error {
				if answer := s.do(ask{path: sessionsPath + "/s1/webhooks", body: document{"url": hook.URL, "event_types": row.EventTypes}}); answer.status != http.StatusOK {
					return errors.New(answer.body)
				}
				return nil
			}
			if !slices.Contains(row.Steps, "register") {
				if err := register(); err != nil {
					t.Fatalf("%s: %v", row.Name, err)
				}
			}
			var worker *idleWorker
			for _, step := range row.Steps {
				var failed error
				shown, shows := strings.CutPrefix(step, "show ")
				switch {
				case shows:
					_, failed = s.hub.AppendEventData(ctx, "s1", "snapshot", document{"screen": shown})
				case step == "connect":
					worker = &idleWorker{}
					_, failed = s.hub.RegisterWorker(ctx, "s1", worker)
				case step == "disconnect":
					s.hub.DeregisterWorker(ctx, "s1", worker)
				case step == "disconnect at once":
					s.hub.DeregisterWorker(ctx, "s1", worker)
					worker = &idleWorker{}
					_, failed = s.hub.RegisterWorker(ctx, "s1", worker)
				case step == "register": // it hears all that happens from the answer on
					failed = register()
				case step == "kick":
					_, failed = s.hub.DisconnectWorker(ctx, "s1")
				case step == "delete":
					// What is not sent yet is dropped with its session.
					holds(patience, func() bool { return len(hook.screens()) >= len(row.Delivered) })
					if answer := s.do(ask{method: http.MethodDelete, path: sessionsPath + "/s1"}); answer.status != http.StatusOK {
						failed = errors.New(answer.body)
					}
				case step != "wait":
					t.Fatalf("%s: what is %q", row.Name, step)
				}
				if failed != nil {
					t.Fatalf("%s: %s: %v", row.Name, step, failed)
				}
			}
			if len(row.Delivered) == 0 {
				holds(aWhile, func() bool { return len(hook.screens()) > 0 })
			} else {
				holds(patience, func() bool { return len(hook.screens()) >= len(row.Delivered) })
			}
			delivered := hook.screens()
			listed := s.do(ask{method: http.MethodGet, path: sessionsPath + "/s1/webhooks"})
			if there := strings.Contains(listed.body, hook.URL); there != row.Listed || !reflect.DeepEqual(delivered, row.Delivered) {
				t.Errorf("%s: delivered %v, listed %v, want %+v", row.Name, delivered, there, row)
			}
			return nil
		}}.answer(t, document{
			"sessions": []any{document{"session_id": "s1", "connector_type": "shell", "auto_start": false}},
			"webhooks": document{"allow_loopback_destinations": true},
		})
	}
}
