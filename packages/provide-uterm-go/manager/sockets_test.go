//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
)

// socketManager serves a manager that asks for no token.
func socketManager(t *testing.T, change func(cfg *ManagerConfig)) (*AgentManager, string) {
	t.Helper()
	cfg := testManager(t, nil).Config
	cfg.StateFile = ""
	change(&cfg)
	server, handler, err := CreateManagerApp(cfg, AppOptions{Getenv: func(string) string { return "" }})
	if err != nil {
		t.Fatal(err)
	}
	web := httptest.NewServer(handler)
	t.Cleanup(web.Close)
	t.Cleanup(func() { server.M.Close(false) })
	return server.M, web.URL
}

func dialManager(t *testing.T, address, path string) *websocket.Conn {
	t.Helper()
	conn, _, err := websocket.Dial(context.Background(), "ws"+strings.TrimPrefix(address, "http")+path, nil)
	if err != nil {
		t.Fatal(err)
	}
	conn.SetReadLimit(1 << 20)
	t.Cleanup(func() { _ = conn.CloseNow() })
	return conn
}

func (m *AgentManager) socketCount() int {
	m.wsMu.Lock()
	defer m.wsMu.Unlock()
	return len(m.sockets)
}

// A dashboard is told each change of the fleet, until it is gone. One that reads nothing
// keeps nobody waiting.
func TestADashboardIsToldOfTheFleet(t *testing.T) {
	m, address := socketManager(t, func(*ManagerConfig) {})
	conn := dialManager(t, address, "/ws/swarm")
	client := dialManager(t, address, "/ws/mcp-client")
	waitFor(t, "both sockets", func() bool { return m.socketCount() == 2 })
	m.PauseSwarm()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	_, text, err := conn.Read(ctx)
	if err != nil {
		t.Fatal(err)
	}
	var status map[string]any
	if err := json.Unmarshal(text, &status); err != nil || status["swarm_paused"] != true {
		t.Errorf("told %s (%v)", text, err)
	}
	feed := newStatusFeed(conn)
	for _, status := range []string{"old", "new"} {
		feed.tell(status)
	}
	if newest := <-feed.newest; newest != "new" {
		t.Errorf("told the %s one", newest)
	}
	_ = conn.Close(websocket.StatusNormalClosure, "")
	_ = client.Close(websocket.StatusNormalClosure, "")
	waitFor(t, "both to be gone", func() bool { return m.socketCount() == 0 })
	feed.tell("late")
	feed.write(context.Background()) // ends, for nobody takes it
}

// The sockets end with the manager, which takes no other then.
func TestSocketsEndWithTheManager(t *testing.T) {
	m, address := socketManager(t, func(*ManagerConfig) {})
	conn := dialManager(t, address, "/ws/swarm")
	waitFor(t, "the socket", func() bool { return m.socketCount() == 1 })
	m.Close(false)
	late := []*websocket.Conn{conn, dialManager(t, address, "/ws/swarm"), dialManager(t, address, "/ws/mcp-client")}
	for i, one := range late {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		if _, _, err := one.Read(ctx); websocket.CloseStatus(err) != websocket.StatusServiceRestart {
			t.Errorf("socket %d ends with %v", i, err)
		}
		cancel()
	}
}

// What is no WebSocket finds nothing at a socket's path.
func TestSocketPathsServeNothingElse(t *testing.T) {
	_, address := socketManager(t, func(*ManagerConfig) {})
	for _, path := range []string{"/ws/swarm", "/ws/mcp-client"} {
		resp, err := http.Get(address + path)
		if err != nil {
			t.Fatal(err)
		}
		_ = resp.Body.Close()
		if resp.StatusCode != http.StatusNotFound {
			t.Errorf("%s: %d", path, resp.StatusCode)
		}
		req, _ := http.NewRequest(http.MethodGet, address+path, nil)
		req.Header.Set("Connection", "Upgrade")
		req.Header.Set("Upgrade", "websocket")
		if resp, err = http.DefaultClient.Do(req); err != nil {
			t.Fatal(err)
		}
		_ = resp.Body.Close()
		if resp.StatusCode < 400 {
			t.Errorf("%s without a key: %d", path, resp.StatusCode)
		}
	}
}

// A manager that is said to do so ends a while after its last client, unless one comes
// back or an agent works.
func TestAutoShutdown(t *testing.T) {
	ended := make(chan struct{}, 4)
	start := func(graceS float64) (*AgentManager, string) {
		m, address := socketManager(t, func(cfg *ManagerConfig) {
			cfg.AutoShutdownEnabled, cfg.AutoShutdownGraceS = true, graceS
		})
		m.Shutdown = func() { ended <- struct{}{} }
		return m, address
	}
	comeAndGo := func(m *AgentManager, address string) {
		conn := dialManager(t, address, "/ws/mcp-client")
		waitFor(t, "the client", func() bool { return m.socketCount() == 1 })
		_ = conn.Close(websocket.StatusNormalClosure, "")
		waitFor(t, "it to be gone", func() bool { return m.socketCount() == 0 })
	}
	timed := func(m *AgentManager) bool {
		m.wsMu.Lock()
		defer m.wsMu.Unlock()
		return m.shutdownTimer != nil
	}

	m, address := start(0.01)
	comeAndGo(m, address)
	select {
	case <-ended:
	case <-time.After(5 * time.Second):
		t.Fatal("it stays")
	}

	m, address = start(3600)
	comeAndGo(m, address)
	waitFor(t, "the timer", func() bool { return timed(m) })
	dialManager(t, address, "/ws/mcp-client")
	waitFor(t, "the timer to stop", func() bool { return !timed(m) })
	m.autoShutdown() // a client is there
	m.Close(false)

	m, address = start(3600)
	worker := newAgentStatus("a")
	worker.State = "running"
	m.mu.Lock()
	m.Agents["a"] = worker
	m.mu.Unlock()
	comeAndGo(m, address)
	m.autoShutdown() // an agent works
	if timed(m) {
		t.Error("it ends although an agent works")
	}
	m.mu.Lock()
	worker.State = "stopped"
	m.mu.Unlock()
	m.Shutdown = nil
	m.autoShutdown() // nobody to tell
	if len(ended) > 0 {
		t.Error("it ended")
	}
}

// The origin of a manager's own pages over TLS is its https one.
func TestOwnOriginOverTLS(t *testing.T) {
	for origin, want := range map[string]string{"https://m.example": "", "http://m.example": "origin not allowed"} {
		r := httptest.NewRequest(http.MethodGet, "https://m.example/health", nil)
		r.TLS = &tls.ConnectionState{}
		r.Header.Set("Origin", origin)
		if got := foreignPage(r, nil, false); got != want {
			t.Errorf("%s: %q", origin, got)
		}
	}
}
