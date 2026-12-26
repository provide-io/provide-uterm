//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"time"
)

// stopTimeout is the graceful-kill duration used by the monitor helpers.
var stopTimeout = time.Duration(stopTimeoutS * float64(time.Second))

// runningStates are the states counted as "alive" for heartbeat/exit handling.
func isRunningState(s string) bool {
	return s == "running" || s == "recovering" || s == "blocked"
}

func isActiveState(s string) bool { return s == "queued" || isRunningState(s) }

// isTerminalState reports whether an agent has finished, one way or the other.
func isTerminalState(s string) bool {
	return s == "stopped" || s == "error" || s == "completed"
}

// sleptFor sleeps for a number of seconds, and reports whether ctx has not ended first.
func sleptFor(ctx context.Context, seconds float64) bool {
	timer := time.NewTimer(time.Duration(seconds * float64(time.Second)))
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return false
	case <-timer.C:
		return true
	}
}

// setAgentExitState updates agent state fields based on a process exit code,
// mirroring _set_agent_exit_state.
func setAgentExitState(agent *AgentStatus, exitCode int) {
	now := nowUnix()
	if exitCode == 0 {
		if agent.State == "error" || (agent.ErrorMessage != nil && *agent.ErrorMessage != "") {
			agent.State = "error"
			if agent.ExitReason == nil || *agent.ExitReason == "" {
				agent.ExitReason = strPtr("reported_error_then_exit_0")
			}
		} else {
			agent.State = "completed"
			agent.CompletedAt = floatPtr(now)
			agent.StoppedAt = floatPtr(now)
			if agent.ExitReason == nil || *agent.ExitReason == "" {
				agent.ExitReason = strPtr("target_reached")
			}
		}
	} else {
		agent.State = "error"
		if agent.ExitReason == nil || *agent.ExitReason == "" {
			agent.ExitReason = strPtr(fmt.Sprintf("exit_code_%d", exitCode))
		}
		if agent.ErrorMessage == nil || *agent.ErrorMessage == "" {
			agent.ErrorMessage = strPtr(fmt.Sprintf("Process exited with code %d", exitCode))
		}
		agent.StoppedAt = floatPtr(now)
	}
}

// handleExitedProcesses updates state for any agent processes that have exited,
// mirroring _handle_exited_processes.
func (pm *AgentProcessManager) handleExitedProcesses() {
	pm.manager.mu.Lock()
	ended := 0
	for id, process := range pm.manager.Processes {
		code, done := process.Poll()
		if !done {
			continue
		}
		pm.logger.Warn(EventAgentExited, "agent_id", id, "exit_code", code)
		delete(pm.manager.Processes, id)
		if agent, ok := pm.manager.Agents[id]; ok {
			setAgentExitState(agent, code)
			ended++
		}
	}
	pm.manager.mu.Unlock()
	if ended > 0 {
		pm.manager.BroadcastStatus()
	}
}

// handleHeartbeatTimeouts marks agents that missed a heartbeat as error,
// mirroring _handle_heartbeat_timeouts.
func (pm *AgentProcessManager) handleHeartbeatTimeouts() {
	now := nowUnix()
	heartbeatTimeout := pm.manager.Config.HeartbeatTimeoutS
	type stopReq struct {
		id   string
		proc processHandle
	}
	var stops []stopReq
	var timedOut []string
	pm.manager.mu.Lock()
	for _, agent := range pm.manager.Agents {
		if isRunningState(agent.State) && now-agent.LastUpdateTime > heartbeatTimeout {
			pm.logger.Warn("agent_heartbeat_timeout", "agent_id", agent.AgentID, "timeout_s", heartbeatTimeout)
			agent.State = "error"
			agent.ErrorMessage = strPtr(fmt.Sprintf("No heartbeat in %.0fs - agent process may have crashed or is stuck", heartbeatTimeout))
			agent.ErrorType = strPtr("HeartbeatTimeout")
			agent.ErrorTimestamp = floatPtr(now)
			agent.ExitReason = strPtr("heartbeat_timeout")
			agent.StoppedAt = floatPtr(now)
			if proc, ok := pm.manager.Processes[agent.AgentID]; ok {
				delete(pm.manager.Processes, agent.AgentID)
				stops = append(stops, stopReq{agent.AgentID, proc})
			}
			timedOut = append(timedOut, agent.AgentID)
		}
	}
	pm.manager.mu.Unlock()
	for _, s := range stops {
		pm.stopProcessTree(s.id, s.proc, stopTimeout)
	}
	if len(timedOut) > 0 {
		pm.manager.BroadcastStatus()
	}
}

// handleStaleQueued launches agents that have been queued too long, mirroring
// _handle_stale_queued.
func (pm *AgentProcessManager) handleStaleQueued() {
	now := nowUnix()
	launches := map[string]string{}
	pm.manager.mu.Lock()
	pm.mu.Lock()
	for id, agent := range pm.manager.Agents {
		if !isQueued(agent) || agent.StartedAt != nil {
			delete(pm.queuedSince, id)
			continue
		}
		since, seen := pm.queuedSince[id]
		if !seen {
			pm.queuedSince[id] = now
			continue
		}
		if now-since < pm.queuedLaunchDelay {
			continue
		}
		delete(pm.queuedSince, id)
		if pm.manager.DesiredAgents > 0 {
			continue
		}
		pm.logger.Warn("stale_queued_agent_launching", "agent_id", id, "queued_s", int(now-since))
		if agent.Config == nil || *agent.Config == "" {
			agent.State = "stopped"
			agent.ExitReason = strPtr("no_config")
			continue
		}
		launches[id] = *agent.Config
	}
	pm.mu.Unlock()
	pm.manager.mu.Unlock()
	for id, config := range launches {
		pm.inBackground(func(ctx context.Context) { pm.launchQueuedAgent(ctx, id, config) })
	}
}

// handleBustRespawn kills running agents flagged BUST when bust_respawn is on,
// mirroring _handle_bust_respawn. The bare AgentStatus has no activity_context,
// so this reads it from Extra.
func (pm *AgentProcessManager) handleBustRespawn() {
	pm.manager.mu.Lock()
	bust := pm.manager.BustRespawn
	paused := pm.manager.SwarmPaused
	pm.manager.mu.Unlock()
	if !bust || paused {
		return
	}
	now := nowUnix()
	type stopReq struct {
		id   string
		proc processHandle
	}
	var stops []stopReq
	pm.manager.mu.Lock()
	for _, agent := range pm.manager.Agents {
		if agent.State != "running" {
			continue
		}
		ctxVal, _ := agent.Extra["activity_context"].(string)
		if strings.ToUpper(ctxVal) != "BUST" {
			continue
		}
		pm.logger.Info("bust_respawn_killing_agent", "agent_id", agent.AgentID)
		agent.State = "stopped"
		agent.ExitReason = strPtr("bust_respawn")
		agent.StoppedAt = floatPtr(now)
		proc := pm.manager.Processes[agent.AgentID]
		delete(pm.manager.Processes, agent.AgentID)
		stops = append(stops, stopReq{agent.AgentID, proc})
	}
	pm.manager.mu.Unlock()
	for _, s := range stops {
		pm.stopProcessTree(s.id, s.proc, stopTimeout)
	}
	pm.manager.BroadcastStatus()
}

// readDir is os.ReadDir, as a package variable only so a test can fail the
// listing, or hand back an entry whose Info fails (a file removed between the
// listing and the stat); neither can be staged on a real directory.
var readDir = os.ReadDir

// cleanupOldWorkerLogs deletes stale .prev and orphan worker log files,
// mirroring _cleanup_old_worker_logs.
func (pm *AgentProcessManager) cleanupOldWorkerLogs() int {
	logDir := pm.logDir
	if logDir == "" {
		logDir = "logs/workers"
	}
	info, err := os.Stat(logDir)
	if err != nil || !info.IsDir() {
		return 0
	}
	cutoff := nowUnix() - WorkerLogRetentionS
	pm.manager.mu.Lock()
	activeIDs := map[string]struct{}{}
	for id := range pm.manager.Agents {
		activeIDs[id] = struct{}{}
	}
	pm.manager.mu.Unlock()
	entries, err := readDir(logDir)
	if err != nil {
		return 0
	}
	deleted := 0
	for _, e := range entries {
		if e.IsDir() {
			continue
		}
		fi, err := e.Info()
		if err != nil {
			continue
		}
		if float64(fi.ModTime().UnixNano())/1e9 >= cutoff {
			continue
		}
		name := e.Name()
		stem := strings.TrimSuffix(name, filepath.Ext(name))
		_, active := activeIDs[stem]
		if strings.HasSuffix(name, ".prev") || (strings.HasSuffix(name, ".log") && !active) {
			if os.Remove(filepath.Join(logDir, name)) == nil {
				deleted++
			}
		}
	}
	if deleted > 0 {
		pm.logger.Info("worker_log_cleanup", "deleted", deleted)
	}
	return deleted
}

// lookAtAll looks at the whole fleet once.
func (pm *AgentProcessManager) lookAtAll() {
	pm.round.Lock()
	defer pm.round.Unlock()
	pm.handleExitedProcesses()
	pm.handleHeartbeatTimeouts()
	pm.handleStaleQueued()
	pm.handleBustRespawn()
	pm.handleDesiredState()
}

// MonitorProcesses runs the supervision loop until ctx is cancelled, mirroring
// monitor_processes.
func (pm *AgentProcessManager) MonitorProcesses(ctx context.Context) {
	iter := 0
	for {
		pm.lookAtAll()
		iter++
		if iter%360 == 0 {
			pm.cleanupOldWorkerLogs()
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(time.Duration(pm.manager.HealthCheckInterval) * time.Second):
		}
	}
}

// collectSpawnConfigs mirrors _collect_spawn_configs.
func collectSpawnConfigs(active, dead []*AgentStatus, last string) []string {
	pick := func(list []*AgentStatus) []string {
		var out []string
		for _, a := range list {
			if a.Config != nil && *a.Config != "" {
				out = append(out, *a.Config)
			}
		}
		return out
	}
	configs := pick(active)
	if len(configs) == 0 {
		configs = pick(dead)
	}
	if len(configs) == 0 && last != "" {
		configs = []string{last}
	}
	return configs
}

// handleDesiredState enforces the desired agent count, mirroring
// _handle_desired_state.
func (pm *AgentProcessManager) handleDesiredState() {
	pm.manager.mu.Lock()
	desired := pm.manager.DesiredAgents
	paused := pm.manager.SwarmPaused
	pm.manager.mu.Unlock()
	if desired <= 0 || paused {
		return
	}
	// Prune terminal agents.
	type stopReq struct {
		id   string
		proc processHandle
	}
	var pruneStops []stopReq
	var dead []*AgentStatus
	pm.manager.mu.Lock()
	for _, id := range slices.Sorted(maps.Keys(pm.manager.Agents)) {
		if a := pm.manager.Agents[id]; pm.hasFinished(a) {
			dead = append(dead, a)
		}
	}
	for _, d := range dead {
		if proc, ok := pm.manager.Processes[d.AgentID]; ok {
			delete(pm.manager.Processes, d.AgentID)
			pruneStops = append(pruneStops, stopReq{d.AgentID, proc})
		}
		delete(pm.manager.Agents, d.AgentID)
	}
	var active []*AgentStatus
	for _, id := range slices.Sorted(maps.Keys(pm.manager.Agents)) {
		if a := pm.manager.Agents[id]; isActiveState(a.State) || pm.isComing(id) {
			active = append(active, a)
		}
	}
	deficit := desired - len(active)
	pm.manager.mu.Unlock()

	if deficit > 0 {
		pm.spawnToDesired(deficit, active, dead)
	} else if deficit < 0 {
		pm.killExcess(-deficit, active)
	}
	for _, s := range pruneStops {
		pm.stopProcessTree(s.id, s.proc, stopTimeout)
	}
}

// spawnToDesired spawns deficit new agents, mirroring _spawn_to_desired.
func (pm *AgentProcessManager) spawnToDesired(deficit int, active, dead []*AgentStatus) {
	pm.mu.Lock()
	last := pm.lastSpawnConfig
	pm.mu.Unlock()
	pm.manager.mu.Lock()
	desired := pm.manager.DesiredAgents
	configs := collectSpawnConfigs(active, dead, last)
	pm.manager.mu.Unlock()
	if len(configs) == 0 {
		return
	}
	config := configs[0]
	for range deficit {
		pm.manager.mu.Lock()
		room := pm.manager.freePlaces() > 0
		var id string
		if room {
			id = indexedAgentID(pm.reserveIndexes(1))
			pm.queueAgent(id, config)
		}
		pm.manager.mu.Unlock()
		if !room {
			pm.logger.Warn("desired_state_at_max_agents", "desired", desired, "max_agents", pm.manager.MaxAgents)
			return
		}
		pm.logger.Info("desired_state_spawning", "agent_id", id, "deficit", deficit, "desired", desired)
		pm.inBackground(func(ctx context.Context) { pm.launchQueuedAgent(ctx, id, config) })
	}
}

// killExcess trims down to the desired count, mirroring _kill_excess.
func (pm *AgentProcessManager) killExcess(excess int, active []*AgentStatus) {
	sorted := make([]*AgentStatus, len(active))
	copy(sorted, active)
	sort.Slice(sorted, func(i, j int) bool { return sorted[i].AgentID > sorted[j].AgentID })
	if excess > len(sorted) {
		excess = len(sorted)
	}
	desired := pm.manager.DesiredAgents
	for _, agent := range sorted[:excess] {
		pm.logger.Info("desired_state_killing", "agent_id", agent.AgentID, "excess", excess, "desired", desired)
		pm.KillAgent(agent.AgentID)
		pm.manager.mu.Lock()
		delete(pm.manager.Agents, agent.AgentID)
		delete(pm.manager.Processes, agent.AgentID)
		pm.manager.mu.Unlock()
	}
}
