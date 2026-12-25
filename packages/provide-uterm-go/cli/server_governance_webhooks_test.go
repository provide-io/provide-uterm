//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// judgedConn is a browser that says when it is closed.
type judgedConn struct {
	wiringConn
	closed chan string
}

func (c *judgedConn) SendText(context.Context, string) error { return nil }

func (c *judgedConn) Close(_ context.Context, _ int, reason string) error {
	c.closed <- reason
	return nil
}

// The connections of a server that names a behavioral audit webhook are judged
// by it, and closed on its word.
func TestTheServerAuditsHowItsUsersType(t *testing.T) {
	thresholds := make(chan any, 1)
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var asked map[string]any
		_ = json.NewDecoder(r.Body).Decode(&asked)
		thresholds <- asked["thresholds"]
		_, _ = io.WriteString(w, `{"action":"deny","reason":"a robot"}`)
	}))
	defer endpoint.Close()
	slowest := 0.5
	b := buildForRateLimits(t, func(cfg *serverconfig.UtermServerConfig) {
		cfg.Governance.BehavioralAuditURL = &endpoint.URL
		cfg.Governance.BehavioralAuditIntervalS = 1
		cfg.Governance.BehavioralMinJitter = &slowest
	})
	defer b.hub.Shutdown()
	conn := &judgedConn{closed: make(chan string, 1)}
	if _, err := b.hub.RegisterBrowser(context.Background(), "w1", conn, "operator", false); err != nil {
		t.Fatal(err)
	}
	select {
	case reason := <-conn.closed:
		if reason != "a robot" {
			t.Errorf("closed for %q", reason)
		}
	case <-time.After(15 * time.Second):
		t.Fatal("nobody was judged")
	}
	if got := (<-thresholds).(map[string]any); got["min_jitter"] != 0.5 || got["max_cps"] != nil {
		t.Errorf("thresholds %v", got)
	}
}

// Joining a session is an event of a server that names a telemetry webhook.
func TestTheServerTellsItsTelemetryWebhook(t *testing.T) {
	told := make(chan string, 1)
	endpoint := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		told <- string(body)
	}))
	defer endpoint.Close()
	b := buildForRateLimits(t, func(cfg *serverconfig.UtermServerConfig) {
		cfg.Governance.TelemetryWebhookURL = &endpoint.URL
	})
	conn := &judgedConn{closed: make(chan string, 1)}
	if _, err := b.hub.RegisterBrowser(context.Background(), "w1", conn, "operator", false); err != nil {
		t.Fatal(err)
	}
	if body := <-told; !strings.Contains(body, `"event_type":"session.registered"`) {
		t.Errorf("told %s", body)
	}
	if _, err := b.hub.RegisterBrowser(context.Background(), "w2", conn, "operator", false); err != nil {
		t.Fatal(err)
	}
	_ = b.shutdown() // delivers what happened before
	select {
	case body := <-told:
		if !strings.Contains(body, `"worker_id":"w2"`) {
			t.Errorf("told %s", body)
		}
	default:
		t.Error("the last event was lost")
	}
}
