//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"encoding/json"
	"net/http"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// closeUnauthorized is what a socket without the right token is closed with. The
// refusal of a handshake is not shown to the page that asked for it.
const closeUnauthorized websocket.StatusCode = 4403

// statusWriteTimeout is how long a dashboard may take to take a status.
const statusWriteTimeout = 10 * time.Second

// acceptSocket accepts a WebSocket. Whose page it comes from is judged before
// (refuseForeignPages). It answers and returns nil where there is none.
func acceptSocket(w http.ResponseWriter, r *http.Request) *websocket.Conn {
	if !isWebsocket(r) {
		detailError(w, http.StatusNotFound, http.StatusText(http.StatusNotFound))
		return nil
	}
	conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{InsecureSkipVerify: true})
	if err != nil {
		return nil // answered by the library
	}
	return conn
}

// refuseSocket closes a socket whose token is not the right one.
func refuseSocket(w http.ResponseWriter, r *http.Request) {
	if conn := acceptSocket(w, r); conn != nil {
		_ = conn.Close(closeUnauthorized, "")
	}
}

// statusFeed is a dashboard. It gets the newest status, and none that a newer one has
// taken the place of while it was slow: each tells all there is.
type statusFeed struct {
	conn   *websocket.Conn
	mu     sync.Mutex
	newest chan string
}

func newStatusFeed(conn *websocket.Conn) *statusFeed {
	return &statusFeed{conn: conn, newest: make(chan string, 1)}
}

// tell gives a dashboard a status, without waiting for it.
func (f *statusFeed) tell(status string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	select {
	case <-f.newest:
	default:
	}
	f.newest <- status
}

// write sends each status until ctx ends or the dashboard takes none.
func (f *statusFeed) write(ctx context.Context) {
	for {
		select {
		case <-ctx.Done():
			return
		case status := <-f.newest:
			writing, cancel := context.WithTimeout(ctx, statusWriteTimeout)
			err := f.conn.Write(writing, websocket.MessageText, []byte(status))
			cancel()
			if err != nil {
				_ = f.conn.CloseNow()
				return
			}
		}
	}
}

// readToEnd reads what a peer says, which is nothing to the manager, until it is gone.
func readToEnd(conn *websocket.Conn) {
	defer func() { _ = conn.CloseNow() }()
	for {
		if _, _, err := wsalive.Read(context.Background(), conn); err != nil {
			return
		}
	}
}

// handleSwarmSocket serves /ws/swarm, which tells a dashboard each change of the fleet.
func (s *Server) handleSwarmSocket(w http.ResponseWriter, r *http.Request) {
	conn := acceptSocket(w, r)
	if conn == nil {
		return
	}
	feed := newStatusFeed(conn)
	if !s.M.enterSocket(conn, feed) {
		return
	}
	defer s.M.leaveSocket(conn)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go feed.write(ctx)
	readToEnd(conn)
}

// handleMCPClientSocket serves /ws/mcp-client, which an MCP client holds open for as long
// as it wants the manager.
func (s *Server) handleMCPClientSocket(w http.ResponseWriter, r *http.Request) {
	conn := acceptSocket(w, r)
	if conn == nil || !s.M.enterSocket(conn, nil) {
		return
	}
	defer s.M.mcpClientLeft(conn)
	s.M.mcpClientCame()
	readToEnd(conn)
}

// enterSocket counts a socket among those that end with the manager: a dashboard with its
// feed, an MCP client without one. A manager that is closed takes none.
func (m *AgentManager) enterSocket(conn *websocket.Conn, feed *statusFeed) bool {
	m.wsMu.Lock()
	closed := m.socketsClosed
	if !closed {
		m.sockets[conn] = feed
	}
	m.wsMu.Unlock()
	if closed {
		_ = conn.Close(websocket.StatusServiceRestart, "")
	}
	return !closed
}

func (m *AgentManager) leaveSocket(conn *websocket.Conn) {
	m.wsMu.Lock()
	defer m.wsMu.Unlock()
	delete(m.sockets, conn)
}

// closeSockets ends every socket, and takes no other.
func (m *AgentManager) closeSockets() {
	m.wsMu.Lock()
	defer m.wsMu.Unlock()
	m.socketsClosed = true
	m.stopAutoShutdown()
	for conn := range m.sockets {
		go func() { _ = conn.Close(websocket.StatusServiceRestart, "") }()
	}
}

// BroadcastStatus tells every dashboard the current status, mirroring broadcast_status.
func (m *AgentManager) BroadcastStatus() {
	// SwarmStatus.MarshalJSON encodes a map it just decoded from JSON (and
	// GetSwarmStatus sets no Extra), so this cannot fail.
	status, _ := json.Marshal(m.GetSwarmStatus())
	m.wsMu.Lock()
	defer m.wsMu.Unlock()
	for _, feed := range m.sockets {
		if feed != nil {
			feed.tell(string(status))
		}
	}
}

// mcpClients counts the clients that want the manager. The caller holds wsMu.
func (m *AgentManager) mcpClients() int {
	clients := 0
	for _, feed := range m.sockets {
		if feed == nil {
			clients++
		}
	}
	return clients
}

// stopAutoShutdown has the manager stay. The caller holds wsMu.
func (m *AgentManager) stopAutoShutdown() bool {
	timer := m.shutdownTimer
	m.shutdownTimer = nil
	return timer != nil && timer.Stop()
}

// mcpClientCame has the manager stay, for a client wants it.
func (m *AgentManager) mcpClientCame() {
	m.wsMu.Lock()
	defer m.wsMu.Unlock()
	if m.stopAutoShutdown() {
		m.logger.Info("auto_shutdown_cancelled", "reason", "mcp_client_connected")
	}
	m.logger.Info("mcp_client_registered", "total", m.mcpClients())
}

// mcpClientLeft has the manager end after a while if that was the last client and no
// agent works, where the settings say so.
func (m *AgentManager) mcpClientLeft(conn *websocket.Conn) {
	m.leaveSocket(conn)
	active := m.hasActiveAgents()
	m.wsMu.Lock()
	defer m.wsMu.Unlock()
	remaining := m.mcpClients()
	m.logger.Info("mcp_client_unregistered", "remaining", remaining)
	if remaining > 0 || m.socketsClosed || !m.Config.AutoShutdownEnabled {
		return
	}
	if active {
		m.logger.Info("auto_shutdown_deferred", "reason", "active_agents")
		return
	}
	grace := m.Config.AutoShutdownGraceS
	m.logger.Info("auto_shutdown_scheduled", "grace_s", grace)
	m.stopAutoShutdown()
	m.shutdownTimer = time.AfterFunc(time.Duration(grace*float64(time.Second)), m.autoShutdown)
}

// autoShutdown ends the manager if still nobody wants it.
func (m *AgentManager) autoShutdown() {
	m.wsMu.Lock()
	clients := m.mcpClients()
	m.wsMu.Unlock()
	if clients > 0 {
		return
	}
	if m.hasActiveAgents() {
		m.logger.Info("auto_shutdown_aborted", "reason", "active_agents_during_grace")
		return
	}
	m.logger.Info("auto_shutdown_executing")
	if m.Shutdown != nil {
		m.Shutdown()
	}
}

func (m *AgentManager) hasActiveAgents() bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, agent := range m.Agents {
		if isActiveState(agent.State) {
			return true
		}
	}
	return false
}
