//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"errors"
	"fmt"
	"os"
	"slices"
	"sync"
	"sync/atomic"
)

// launch is an agent whose process is being started, until it is entered.
type launch struct {
	done chan struct{}
	err  error
}

// restart is what waits for an agent to end, to start it again.
type restart struct {
	cancel context.CancelFunc
	done   chan struct{}
}

// spawnTasks is what starts agents in the background and can be cancelled together.
type spawnTasks struct {
	ctx     context.Context
	cancel  context.CancelFunc
	running sync.WaitGroup
	left    atomic.Int64
}

// inBackground runs work until it is done or CancelSpawn is called.
func (pm *AgentProcessManager) inBackground(work func(ctx context.Context)) {
	pm.mu.Lock()
	if pm.spawns == nil {
		pm.spawns = &spawnTasks{}
		pm.spawns.ctx, pm.spawns.cancel = context.WithCancel(context.Background())
	}
	tasks := pm.spawns
	tasks.running.Add(1)
	tasks.left.Add(1)
	pm.mu.Unlock()
	go func() {
		defer tasks.running.Done()
		defer tasks.left.Add(-1)
		work(tasks.ctx)
	}()
}

// CancelSpawn ends what starts agents in the background, and says whether anything
// did. The agents that still waited for it become stopped: left as they are, they
// would be started later all the same.
func (pm *AgentProcessManager) CancelSpawn() bool {
	pm.mu.Lock()
	tasks := pm.spawns
	pm.spawns = nil
	pm.mu.Unlock()
	cancelled := false
	if tasks != nil {
		cancelled = tasks.left.Load() > 0
		tasks.cancel()
		tasks.running.Wait()
	}
	pm.settled()

	pm.manager.mu.Lock()
	waiting := 0
	for _, agent := range pm.manager.Agents {
		if isQueued(agent) {
			neverStarted(agent, "stopped", "launch_cancelled")
			waiting++
		}
	}
	pm.manager.mu.Unlock()
	if waiting > 0 {
		pm.manager.BroadcastStatus()
	}
	return cancelled
}

// isQueued reports whether an agent waits for this manager to start it. A worker may
// say it is queued as well.
func isQueued(agent *AgentStatus) bool {
	return agent != nil && agent.State == "queued" && agent.PID != nil && *agent.PID == 0
}

// neverStarted notes what became of an agent that was queued.
func neverStarted(agent *AgentStatus, state, reason string) {
	agent.StoppedAt = floatPtr(nowUnix())
	agent.State = state
	agent.ExitReason = strPtr(reason)
}

// launchFailed notes why an agent was not started, unless somebody else has started or
// removed it meanwhile.
func (pm *AgentProcessManager) launchFailed(agentID string, err error) {
	pm.manager.mu.Lock()
	if agent := pm.manager.Agents[agentID]; isQueued(agent) {
		neverStarted(agent, "error", "launch_failed")
		agent.ErrorMessage = strPtr("Launch failed: " + err.Error())
	}
	pm.manager.mu.Unlock()
	pm.manager.BroadcastStatus()
}

// settled waits until none of the agents given, or none at all, is being started.
func (pm *AgentProcessManager) settled(agentIDs ...string) {
	pm.manager.mu.Lock()
	var starts []*launch
	for id, start := range pm.starting {
		if len(agentIDs) == 0 || slices.Contains(agentIDs, id) {
			starts = append(starts, start)
		}
	}
	pm.manager.mu.Unlock()
	for _, start := range starts {
		<-start.done
	}
}

// isComing reports whether an agent is being started, or will be once it has ended. The
// caller holds the manager's lock.
func (pm *AgentProcessManager) isComing(agentID string) bool {
	return pm.starting[agentID] != nil || pm.restarting[agentID] != nil
}

// hasFinished reports whether an agent has finished for good. The caller holds the
// manager's lock.
func (pm *AgentProcessManager) hasFinished(agent *AgentStatus) bool {
	return isTerminalState(agent.State) && !pm.isComing(agent.AgentID)
}

// restartWith has startAgain wait for an agent to end and start it, unless something
// does already.
func (pm *AgentProcessManager) restartWith(agentID string, startAgain func(ctx context.Context)) {
	pm.manager.mu.Lock()
	defer pm.manager.mu.Unlock()
	if pm.closing || pm.restarting[agentID] != nil {
		return
	}
	ctx, cancel := context.WithCancel(context.Background())
	waits := &restart{cancel: cancel, done: make(chan struct{})}
	pm.restarting[agentID] = waits
	go func() {
		defer close(waits.done)
		defer cancel()
		startAgain(ctx)
		pm.manager.mu.Lock()
		if pm.restarting[agentID] == waits {
			delete(pm.restarting, agentID)
		}
		pm.manager.mu.Unlock()
	}()
}

// cancelRestarts has the agents given, or all of them, stay ended that were to be
// started again.
func (pm *AgentProcessManager) cancelRestarts(agentIDs ...string) {
	pm.manager.mu.Lock()
	var cancelled []*restart
	for id, waits := range pm.restarting {
		if len(agentIDs) == 0 || slices.Contains(agentIDs, id) {
			waits.cancel()
			delete(pm.restarting, id)
			cancelled = append(cancelled, waits)
		}
	}
	pm.manager.mu.Unlock()
	for _, waits := range cancelled {
		<-waits.done
	}
}

// SpawnAgent starts a worker for agentID from configPath. The start is carried through
// also when who asked for it is gone: a process that was started and not entered would be
// one nobody knows of. Port of process_impl_spawn.spawn_agent.
func (pm *AgentProcessManager) SpawnAgent(ctx context.Context, configPath, agentID string) (string, error) {
	if !plainAgentIDRe.MatchString(agentID) {
		return "", fmt.Errorf("Invalid agent id: %q", agentID) //nolint:staticcheck // matches Python error text
	}
	pm.NoteAgentID(agentID)
	start, err := pm.takePlace(ctx, configPath, agentID)
	if err != nil {
		return "", err
	}
	go func() {
		start.err = pm.start(context.WithoutCancel(ctx), configPath, agentID)
		pm.manager.mu.Lock()
		delete(pm.starting, agentID)
		pm.manager.mu.Unlock()
		close(start.done)
	}()
	select {
	case <-start.done:
	case <-ctx.Done():
		return "", ctx.Err()
	}
	if start.err != nil {
		return "", start.err
	}
	return agentID, nil
}

// takePlace enters an agent as being started, if it may be. Those that are have a place
// already, though nobody sees them yet.
func (pm *AgentProcessManager) takePlace(ctx context.Context, configPath, agentID string) (*launch, error) {
	m := pm.manager
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if pm.closing {
		return nil, errors.New("Manager is shutting down") //nolint:staticcheck // matches Python error text
	}
	if pm.starting[agentID] != nil || lives(m.Processes[agentID]) {
		// A second process under one id would leave the first to nobody.
		return nil, fmt.Errorf("Agent %s is already running", agentID) //nolint:staticcheck // matches Python error text
	}
	taken := len(m.Agents)
	for id := range pm.starting {
		if m.Agents[id] == nil {
			taken++
		}
	}
	if m.Agents[agentID] == nil && taken >= m.MaxAgents {
		return nil, fmt.Errorf("Max agents (%d) reached", m.MaxAgents) //nolint:staticcheck // matches Python error text
	}
	if _, err := os.Stat(configPath); err != nil {
		return nil, fmt.Errorf("Config not found: %s", configPath) //nolint:staticcheck // matches Python error text
	}
	start := &launch{done: make(chan struct{})}
	pm.starting[agentID] = start
	return start, nil
}

func lives(process processHandle) bool {
	if process == nil {
		return false
	}
	_, exited := process.Poll()
	return !exited
}

// StartSpawnSwarm launches SpawnSwarm in the background, mirroring start_spawn_swarm.
func (pm *AgentProcessManager) StartSpawnSwarm(configPaths []string, groupSize int, groupDelay float64, cancelExisting bool, nameStyle, nameBase string) {
	if cancelExisting {
		pm.CancelSpawn()
	}
	pm.inBackground(func(ctx context.Context) {
		_, _ = pm.SpawnSwarm(ctx, configPaths, groupSize, groupDelay, nameStyle, nameBase)
	})
}

// queueAgent registers an agent that is to be started. The caller holds the manager's
// lock.
func (pm *AgentProcessManager) queueAgent(agentID, config string) {
	agent := newAgentStatus(agentID)
	agent.PID = intPtr(0)
	agent.Config = strPtr(config)
	agent.State = "queued"
	pm.manager.Agents[agentID] = agent
}

// SpawnSwarm registers agents as queued, then starts them in staggered groups. Port of
// spawn_swarm.
func (pm *AgentProcessManager) SpawnSwarm(ctx context.Context, configPaths []string, groupSize int, groupDelay float64, nameStyle, nameBase string) ([]string, error) {
	groupSize = max(groupSize, 1)
	agentIDs := []string{}
	total := len(configPaths)

	pm.mu.Lock()
	pm.spawnNameStyle = nameStyle
	pm.spawnNameBase = nameBase
	pm.mu.Unlock()

	pm.manager.mu.Lock()
	baseIndex := pm.reserveIndexes(total)
	// There may be room for the others by the time it is their turn.
	queued := min(max(pm.manager.freePlaces(), 0), total)
	for i, config := range configPaths[:queued] {
		pm.queueAgent(indexedAgentID(baseIndex+i), config)
	}
	pm.manager.mu.Unlock()
	pm.manager.BroadcastStatus()

	for i, config := range configPaths {
		if i > 0 && i%groupSize == 0 && !sleptFor(ctx, groupDelay) {
			return agentIDs, ctx.Err()
		}
		id := indexedAgentID(baseIndex + i)
		if i < queued && !pm.stillQueued(id) {
			continue // somebody else has started or removed it
		}
		_, err := pm.SpawnAgent(ctx, config, id)
		if ctx.Err() != nil {
			return agentIDs, ctx.Err()
		}
		if err != nil {
			pm.logger.Error("agent_spawn_failed_in_group", "agent_id", id, "error_type", fmt.Sprintf("%T", err))
			pm.launchFailed(id, err)
			continue
		}
		agentIDs = append(agentIDs, id)
	}
	pm.logger.Info("swarm_spawn_complete", "started", len(agentIDs), "total", total)
	return agentIDs, nil
}

func (pm *AgentProcessManager) stillQueued(agentID string) bool {
	pm.manager.mu.Lock()
	defer pm.manager.mu.Unlock()
	return isQueued(pm.manager.Agents[agentID])
}

// launchQueuedAgent starts a queued agent and records a launch failure, mirroring
// _launch_queued_agent.
func (pm *AgentProcessManager) launchQueuedAgent(ctx context.Context, agentID, config string) {
	if _, err := pm.SpawnAgent(ctx, config, agentID); err != nil && ctx.Err() == nil {
		pm.logger.Error("stale_queued_agent_launch_failed", "agent_id", agentID, "error_type", fmt.Sprintf("%T", err))
		pm.launchFailed(agentID, err)
	}
}

// Close starts nothing any more, and ends every worker.
func (pm *AgentProcessManager) Close() {
	pm.manager.mu.Lock()
	pm.closing = true
	pm.manager.mu.Unlock()
	pm.cancelRestarts()
	pm.CancelSpawn()
	// The look at the fleet that is being taken takes processes out of the books that it
	// has yet to end. There is no other after it.
	pm.round.Lock()
	defer pm.round.Unlock()
	var ends sync.WaitGroup
	for _, id := range pm.manager.runningIDs() {
		ends.Go(func() { pm.KillAgent(id) })
	}
	ends.Wait()
}
