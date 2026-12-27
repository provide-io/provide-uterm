//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"strings"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
)

// spawnFailedMessage is what a failed single spawn tells the caller, mirroring
// SPAWN_FAILED_MESSAGE. Only a fixed classification goes to diagnostics.
const spawnFailedMessage = "agent spawn failed; the manager log has the cause"

// handleSpawn serves POST /swarm/spawn, mirroring spawn.
func (s *Server) handleSpawn(w http.ResponseWriter, r *http.Request) {
	configPath := r.URL.Query().Get("config_path")
	agentID := r.URL.Query().Get("agent_id")
	// The path as it was given may lead somewhere else a moment later.
	checked, rejected := validateConfigPath(configPath, s.M.Config.SpawnConfigDir, s.getenv)
	if rejected != nil {
		jsonError(w, http.StatusBadRequest, rejected.public)
		return
	}
	if agentID == "" {
		agentID = s.M.PM.AllocateAgentID()
	} else {
		s.M.PM.NoteAgentID(agentID)
	}
	spawned, err := s.M.SpawnAgent(r.Context(), checked, agentID)
	if err != nil {
		reason := "launch_failed"
		switch {
		case strings.HasPrefix(err.Error(), "Max agents ("):
			reason = "max_agents"
		case strings.HasPrefix(err.Error(), "Config not found:"):
			reason = "config_missing"
		}
		s.M.logger.Warn("swarm_spawn_failed", "reason", reason)
		jsonError(w, http.StatusBadRequest, spawnFailedMessage)
		return
	}
	agentID = spawned
	s.M.mu.Lock()
	var pid any
	if a, ok := s.M.Agents[agentID]; ok && a.PID != nil {
		pid = *a.PID
	}
	s.M.mu.Unlock()
	writeJSON(w, http.StatusOK, map[string]any{"agent_id": agentID, "pid": pid})
}

// handleSpawnBatch serves POST /swarm/spawn-batch, mirroring spawn_batch.
func (s *Server) handleSpawnBatch(w http.ResponseWriter, r *http.Request) {
	req := SpawnBatchRequest{GroupSize: 1, GroupDelay: 12.0, NameStyle: "random"}
	if r.Body != nil {
		raw, err := io.ReadAll(r.Body)
		if err != nil || !boundedjson.Within(raw, boundedjson.MaxDepth) {
			writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "invalid request body"})
			return
		}
		if err := json.NewDecoder(bytes.NewReader(raw)).Decode(&req); err != nil && err.Error() != "EOF" {
			writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "invalid request body"})
			return
		}
	}
	if len(req.ConfigPaths) < 1 {
		writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "config_paths must not be empty"})
		return
	}
	if req.GroupSize <= 0 {
		writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "group_size must be > 0"})
		return
	}
	if req.GroupDelay < 0 {
		writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "group_delay must be >= 0"})
		return
	}
	if err := s.M.refuseOversizedBatch(len(req.ConfigPaths)); err != nil {
		jsonError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	configPaths, rejected := checkedConfigPaths(req.ConfigPaths, s.M.Config.SpawnConfigDir, s.getenv)
	if rejected != nil {
		jsonError(w, http.StatusBadRequest, rejected.public)
		return
	}
	total := len(configPaths)
	groups := (total + req.GroupSize - 1) / req.GroupSize

	s.M.PM.StartSpawnSwarm(configPaths, req.GroupSize, req.GroupDelay, true, req.NameStyle, req.NameBase)
	_ = s.M.SetDesired(total) // no larger than the batch may be

	writeJSON(w, http.StatusOK, map[string]any{
		"status":                 "spawning",
		"total_agents":           total,
		"group_size":             req.GroupSize,
		"group_delay":            req.GroupDelay,
		"total_groups":           groups,
		"estimated_time_seconds": float64(groups-1) * req.GroupDelay,
		"desired_agents":         total,
	})
}

// handleSetDesired serves POST /swarm/desired, mirroring set_desired.
func (s *Server) handleSetDesired(w http.ResponseWriter, r *http.Request) {
	body, ok := decodeJSONMap(r)
	if !ok {
		jsonError(w, http.StatusBadRequest, "count must be an integer")
		return
	}
	count := 0
	if raw, present := body["count"]; present {
		if count, ok = wholeNumber(raw); !ok {
			jsonError(w, http.StatusBadRequest, "count must be an integer")
			return
		}
	}
	if err := s.M.SetDesired(count); err != nil {
		jsonError(w, http.StatusBadRequest, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"desired_agents": count})
}

// handleBustRespawn serves POST /swarm/bust-respawn, mirroring
// toggle_bust_respawn.
func (s *Server) handleBustRespawn(w http.ResponseWriter, r *http.Request) {
	body, _ := decodeJSONMap(r)
	s.M.mu.Lock()
	enabled := !s.M.BustRespawn
	if v, ok := body["enabled"]; ok {
		enabled = deckmux.PythonTruthy(v)
	}
	s.M.BustRespawn = enabled
	s.M.mu.Unlock()
	s.M.BroadcastStatus()
	writeJSON(w, http.StatusOK, map[string]any{"bust_respawn": enabled})
}

// handleKillAll serves POST /swarm/kill-all.
func (s *Server) handleKillAll(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.M.KillAll())
}

// handleClear serves POST /swarm/clear.
func (s *Server) handleClear(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.M.ClearSwarm())
}

// handlePrune serves POST /swarm/prune.
func (s *Server) handlePrune(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.M.PruneDead())
}

// handlePauseSwarm serves POST /swarm/pause.
func (s *Server) handlePauseSwarm(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.M.PauseSwarm())
}

// handleResumeSwarm serves POST /swarm/resume.
func (s *Server) handleResumeSwarm(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.M.ResumeSwarm())
}

// agentControl is the shared body of pause/resume: it sets paused then queues
// the worker command (the bare manager has no local-runtime plugin).
func (s *Server) agentControl(w http.ResponseWriter, r *http.Request, action string, paused bool) {
	agentID := r.PathValue("agent_id")
	s.M.mu.Lock()
	agent, ok := s.M.Agents[agentID]
	if !ok {
		s.M.mu.Unlock()
		jsonError(w, http.StatusNotFound, "Agent "+agentID+" not found")
		return
	}
	agent.Paused = paused
	queued := queueManagerCommand(agent, action, map[string]any{})
	state := agent.State
	s.M.mu.Unlock()
	s.M.BroadcastStatus()
	writeJSON(w, http.StatusOK, buildActionResponse(agentID, action, "worker_queue", false, true,
		map[string]any{"paused": paused, "queued_command": queued}, state))
}

// handlePauseAgent serves POST /agent/{agent_id}/pause.
func (s *Server) handlePauseAgent(w http.ResponseWriter, r *http.Request) {
	s.agentControl(w, r, "pause", true)
}

// handleResumeAgent serves POST /agent/{agent_id}/resume.
func (s *Server) handleResumeAgent(w http.ResponseWriter, r *http.Request) {
	s.agentControl(w, r, "resume", false)
}

// handleRestartAgent serves POST /agent/{agent_id}/restart, mirroring
// restart_agent (worker_queue path).
func (s *Server) handleRestartAgent(w http.ResponseWriter, r *http.Request) {
	agentID := r.PathValue("agent_id")
	s.M.mu.Lock()
	agent, ok := s.M.Agents[agentID]
	if !ok {
		s.M.mu.Unlock()
		jsonError(w, http.StatusNotFound, "Agent "+agentID+" not found")
		return
	}
	queued := queueManagerCommand(agent, "restart", map[string]any{})
	agent.Paused = false
	state := agent.State
	var config string
	if agent.Config != nil {
		config = *agent.Config
	}
	s.M.mu.Unlock()
	if config != "" {
		s.M.PM.restartWith(agentID, func(ctx context.Context) {
			s.respawnAfterRestartExit(ctx, agentID, config, restartExitTimeoutS, restartPollS)
		})
	}
	s.M.BroadcastStatus()
	writeJSON(w, http.StatusOK, buildActionResponse(agentID, "restart", "worker_queue", false, true,
		map[string]any{"queued_command": queued}, state))
}

// How long an agent that was told to restart may take to end, and how often it is looked
// at meanwhile.
const (
	restartExitTimeoutS = 60.0
	restartPollS        = 0.5
)

// respawnAfterRestartExit waits for agentID to end, then starts it again from configPath,
// mirroring _respawn_after_restart_exit.
func (s *Server) respawnAfterRestartExit(ctx context.Context, agentID, configPath string, exitTimeoutS, pollIntervalS float64) {
	deadline := time.Now().Add(time.Duration(exitTimeoutS * float64(time.Second)))
	for state := ""; !isTerminalState(state); {
		if !time.Now().Before(deadline) {
			s.M.logger.Warn("respawn_after_restart_exit_timeout", "agent_id", agentID, "timeout_s", exitTimeoutS)
			return
		}
		if !sleptFor(ctx, pollIntervalS) {
			return
		}
		s.M.mu.Lock()
		agent, ok := s.M.Agents[agentID]
		if ok {
			state = agent.State
		}
		s.M.mu.Unlock()
		if !ok {
			return
		}
	}
	// A worker may say that it has finished before its process has.
	s.M.PM.endProcess(agentID)
	s.M.mu.Lock()
	if agent, ok := s.M.Agents[agentID]; ok {
		// The new process would take the command as its own, and end.
		agent.PendingCommandSeq = 0
		agent.PendingCommandType = nil
		agent.PendingCommandPayload = map[string]any{}
	}
	s.M.mu.Unlock()
	if _, err := s.M.SpawnAgent(ctx, configPath, agentID); err != nil {
		s.M.logger.Warn("respawn_after_restart_failed", "agent_id", agentID, "config_path", configPath, "error", err.Error())
		return
	}
	s.M.logger.Info("respawn_after_restart_complete", "agent_id", agentID)
}
