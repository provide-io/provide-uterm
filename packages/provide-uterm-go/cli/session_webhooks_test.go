//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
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
