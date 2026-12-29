//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fileio"
)

// AgentManager is the generic coordinator for an agent swarm, mirroring
// AgentManager in core.py.
type AgentManager struct {
	Config              ManagerConfig
	MaxAgents           int
	StateFile           string
	HealthCheckInterval int
	startTime           float64

	mu            sync.Mutex
	Agents        map[string]*AgentStatus
	Processes     map[string]processHandle
	DesiredAgents int
	SwarmPaused   bool
	BustRespawn   bool

	Timeseries *TimeseriesManager
	PM         *AgentProcessManager

	// wsMu guards the sockets: each dashboard with its feed, and each MCP client
	// without one.
	wsMu          sync.Mutex
	sockets       map[*websocket.Conn]*statusFeed
	socketsClosed bool
	shutdownTimer *time.Timer

	// Shutdown is called when the last MCP client has been gone for a while, to stop
	// the server.
	Shutdown func()

	writing sync.Mutex
	closed  sync.Once

	now    func() float64
	logger *slog.Logger
}

// NewAgentManager constructs a manager and its timeseries manager. now is
// injectable (nil = wall-clock).
func NewAgentManager(cfg ManagerConfig, tsPlugin TimeseriesPlugin, now func() float64) *AgentManager {
	if now == nil {
		now = nowUnix
	}
	m := &AgentManager{
		Config:              cfg,
		MaxAgents:           cfg.MaxAgents,
		StateFile:           cfg.StateFile,
		HealthCheckInterval: cfg.HealthCheckIntervalS,
		startTime:           now(),
		Agents:              map[string]*AgentStatus{},
		Processes:           map[string]processHandle{},
		sockets:             map[*websocket.Conn]*statusFeed{},
		now:                 now,
		logger:              getLogger("provide.uterm.manager.core"),
	}
	tsDir := cfg.TimeseriesDir
	if tsDir == "" {
		tsDir = "logs/metrics"
	}
	interval := cfg.TimeseriesIntervalS
	if interval == 0 {
		interval = TimeseriesIntervalS
	}
	m.Timeseries = NewTimeseriesManager(m.GetSwarmStatus, tsDir, interval, tsPlugin, now)
	return m
}

// --- Delegated process management ---

// SpawnAgent forwards to the process manager.
func (m *AgentManager) SpawnAgent(ctx context.Context, configPath, agentID string) (string, error) {
	return m.PM.SpawnAgent(ctx, configPath, agentID)
}

// KillAgent forwards to the process manager.
func (m *AgentManager) KillAgent(agentID string) { m.PM.KillAgent(agentID) }

// --- Fleet operations ---

// freePlaces is how many agents more there may be. The caller holds the lock.
func (m *AgentManager) freePlaces() int { return m.MaxAgents - len(m.Agents) }

// SetDesired has the fleet be of count agents from now on, or returns what to tell the
// caller.
func (m *AgentManager) SetDesired(count int) error {
	if count < 0 {
		return errors.New("count must be >= 0")
	}
	if count > m.MaxAgents {
		return fmt.Errorf("count must be <= max agents (%d)", m.MaxAgents)
	}
	m.mu.Lock()
	m.DesiredAgents = count
	m.mu.Unlock()
	m.PM.SyncNextAgentIndex()
	return nil
}

// refuseOversizedBatch is what to tell the caller when size agents are more than there
// may be. Told before the first is started: the others would only be missing later.
func (m *AgentManager) refuseOversizedBatch(size int) error {
	if size > m.MaxAgents {
		return fmt.Errorf("config_paths must not exceed max agents (%d)", m.MaxAgents)
	}
	return nil
}

// endAll starts nothing any more and ends every process. The fleet stays that way: no
// agent is wanted, and none comes back that was to restart.
func (m *AgentManager) endAll() []string {
	m.mu.Lock()
	m.DesiredAgents = 0
	m.mu.Unlock()
	m.PM.cancelRestarts()
	m.PM.CancelSpawn()
	ids := m.runningIDs()
	for _, id := range ids {
		m.KillAgent(id)
	}
	return ids
}

// runningIDs are the agents that have a process, in order.
func (m *AgentManager) runningIDs() []string {
	m.mu.Lock()
	defer m.mu.Unlock()
	return append([]string{}, slices.Sorted(maps.Keys(m.Processes))...)
}

// KillAll cancels pending spawns and kills all running processes, mirroring
// kill_all.
func (m *AgentManager) KillAll() map[string]any {
	killed := m.endAll()
	return map[string]any{"killed": killed, "count": len(killed)}
}

// ClearSwarm kills all processes and removes all registrations, mirroring
// clear_swarm.
func (m *AgentManager) ClearSwarm() map[string]any {
	m.endAll()
	m.mu.Lock()
	count := len(m.Agents)
	m.Agents = map[string]*AgentStatus{}
	m.Processes = map[string]processHandle{}
	m.mu.Unlock()
	m.BroadcastStatus()
	return map[string]any{"cleared": count}
}

// PruneDead removes agents that have finished for good, mirroring prune_dead.
func (m *AgentManager) PruneDead() map[string]any {
	m.mu.Lock()
	var dead []string
	for id, agent := range m.Agents {
		if m.PM.hasFinished(agent) {
			dead = append(dead, id)
			delete(m.Agents, id)
		}
	}
	remaining := len(m.Agents)
	m.mu.Unlock()
	for _, id := range dead {
		m.PM.endProcess(id)
	}
	m.BroadcastStatus()
	return map[string]any{"pruned": len(dead), "remaining": remaining}
}

// PauseSwarm pauses the swarm and marks active agents paused, mirroring
// pause_swarm.
func (m *AgentManager) PauseSwarm() map[string]any {
	m.mu.Lock()
	m.SwarmPaused = true
	affected := 0
	for _, a := range m.Agents {
		if a.State == "running" || a.State == "recovering" || a.State == "blocked" {
			a.Paused = true
		}
		if a.Paused {
			affected++
		}
	}
	m.mu.Unlock()
	m.BroadcastStatus()
	return map[string]any{"paused": true, "affected": affected}
}

// ResumeSwarm resumes the swarm, mirroring resume_swarm.
func (m *AgentManager) ResumeSwarm() map[string]any {
	m.mu.Lock()
	m.SwarmPaused = false
	resumed := 0
	for _, a := range m.Agents {
		if a.Paused {
			a.Paused = false
			resumed++
		}
	}
	m.mu.Unlock()
	m.BroadcastStatus()
	return map[string]any{"paused": false, "resumed": resumed}
}

// --- Timeseries delegation ---

// GetTimeseriesInfo forwards to the timeseries manager.
func (m *AgentManager) GetTimeseriesInfo() map[string]any { return m.Timeseries.GetInfo() }

// GetTimeseriesRecent forwards to the timeseries manager.
func (m *AgentManager) GetTimeseriesRecent(limit int) []map[string]any {
	return m.Timeseries.GetRecent(limit)
}

// GetTimeseriesSummary forwards to the timeseries manager.
func (m *AgentManager) GetTimeseriesSummary(windowMinutes int) map[string]any {
	return m.Timeseries.GetSummary(windowMinutes)
}

// --- Swarm status ---

// GetSwarmStatus builds the current swarm status snapshot, mirroring
// get_swarm_status (base-only builder).
func (m *AgentManager) GetSwarmStatus() *SwarmStatus {
	m.mu.Lock()
	agents := make([]*AgentStatus, 0, len(m.Agents))
	for _, id := range slices.Sorted(maps.Keys(m.Agents)) {
		agents = append(agents, m.Agents[id].clone())
	}
	running, completed, errs, stopped := 0, 0, 0, 0
	for _, a := range agents {
		switch a.State {
		case "running", "recovering":
			running++
		case "blocked":
			running++
			errs++
		case "completed":
			completed++
		case "error", "disconnected":
			errs++
		case "stopped":
			stopped++
		}
	}
	desired := m.DesiredAgents
	paused := m.SwarmPaused
	bust := m.BustRespawn
	m.mu.Unlock()

	tsFile := m.Timeseries.Path
	return &SwarmStatus{
		TotalAgents:               len(agents),
		Running:                   running,
		Completed:                 completed,
		Errors:                    errs,
		Stopped:                   stopped,
		UptimeSeconds:             m.now() - m.startTime,
		TimeseriesFile:            &tsFile,
		TimeseriesIntervalSeconds: m.Timeseries.IntervalS,
		TimeseriesSamples:         m.Timeseries.SamplesCount,
		SwarmPaused:               paused,
		BustRespawn:               bust,
		DesiredAgents:             desired,
		Agents:                    agents,
	}
}

// --- State persistence ---

// writeState writes the state dict to disk atomically, mirroring _write_state.
func (m *AgentManager) writeState(state map[string]any) {
	if m.StateFile == "" {
		return
	}
	m.writing.Lock()
	defer m.writing.Unlock()
	data, err := json.MarshalIndent(state, "", "  ")
	if err == nil {
		err = replaceState(m.StateFile, data)
	}
	if err != nil {
		m.logger.Error("state_save_failed")
	}
}

func replaceState(path string, data []byte) error {
	file, err := os.CreateTemp(filepath.Dir(path), ".state-*")
	if err != nil {
		return err
	}
	_, err = file.Write(data)
	err = errors.Join(err, file.Close())
	if err == nil {
		err = os.Rename(file.Name(), path)
	}
	if err != nil {
		_ = os.Remove(file.Name())
	}
	return err
}

// snapshotState builds the persisted state dict.
func (m *AgentManager) snapshotState() map[string]any {
	m.mu.Lock()
	defer m.mu.Unlock()
	agents := map[string]any{}
	for id, a := range m.Agents {
		agents[id] = a.toMap()
	}
	return map[string]any{
		"timestamp":      m.now(),
		"desired_agents": m.DesiredAgents,
		"swarm_paused":   m.SwarmPaused,
		"bust_respawn":   m.BustRespawn,
		"agents":         agents,
	}
}

// restoreAgent restores one agent from saved state, mirroring _restore_agent.
func (m *AgentManager) restoreAgent(agentID string, data map[string]any) {
	if _, ok := m.Agents[agentID]; ok {
		return
	}
	savedState, _ := data["state"].(string)
	if savedState == "" {
		savedState = "stopped"
	}
	switch savedState {
	case "running", "recovering", "disconnected", "queued":
		data["state"] = "stopped"
	}
	if _, ok := data["agent_id"]; !ok {
		data["agent_id"] = agentID
	}
	m.Agents[agentID] = agentStatusFromMap(data)
}

// LoadState loads swarm state from the state file, mirroring _load_state.
func (m *AgentManager) LoadState() {
	if m.StateFile == "" {
		return
	}
	if info, err := os.Lstat(m.StateFile); err != nil || !info.Mode().IsRegular() {
		return
	}
	fileio.KeepToOwner(m.StateFile)
	data, err := os.ReadFile(m.StateFile) //nolint:gosec // operator-owned state file
	if err != nil {
		m.logger.Error("state_load_failed")
		return
	}
	var state map[string]any
	if err := json.Unmarshal(data, &state); err != nil {
		m.logger.Error("state_load_failed")
		return
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if v, ok := state["desired_agents"]; ok {
		m.DesiredAgents = min(max(asInt(v), 0), m.MaxAgents)
	}
	if v, ok := state["swarm_paused"].(bool); ok {
		m.SwarmPaused = v
	}
	if v, ok := state["bust_respawn"].(bool); ok {
		m.BustRespawn = v
	}
	if agents, ok := state["agents"].(map[string]any); ok {
		for id, raw := range agents {
			if ad, ok := raw.(map[string]any); ok {
				m.restoreAgent(id, ad)
			}
		}
	}
	m.logger.Info("agents_loaded_from_state", "count", len(m.Agents), "desired_agents", m.DesiredAgents, "swarm_paused", m.SwarmPaused)
}

// StartBackground launches the monitor, timeseries, and save loops, mirroring
// the background tasks in run(). It returns when ctx is cancelled (after the
// loops observe cancellation) if wait is called via the returned WaitGroup.
func (m *AgentManager) StartBackground(ctx context.Context, wg *sync.WaitGroup) {
	wg.Add(3)
	go func() { defer wg.Done(); m.PM.MonitorProcesses(ctx) }()
	go func() { defer wg.Done(); m.Timeseries.Loop(ctx) }()
	go func() {
		defer wg.Done()
		interval := m.Config.SaveIntervalS
		if interval <= 0 {
			interval = SaveIntervalS
		}
		ticker := time.NewTicker(time.Duration(interval * float64(time.Second)))
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				m.writeState(m.snapshotState())
			}
		}
	}()
}

// Close ends every worker and every socket, and with save writes the fleet down. How many
// agents are wanted is kept. A manager that never served has nothing to write: it is not
// the one whose state is on disk.
func (m *AgentManager) Close(save bool) {
	m.closed.Do(func() {
		m.closeSockets()
		m.PM.Close()
		if save {
			m.writeState(m.snapshotState())
		}
	})
}
