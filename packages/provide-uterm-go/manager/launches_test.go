//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"errors"
	"math"
	"strings"
	"testing"
	"time"
)

// slowGate is a spawn policy that answers when it is let.
type slowGate struct {
	asked chan string
	let   chan bool
}

func newSlowGate() *slowGate { return &slowGate{asked: make(chan string, 8), let: make(chan bool, 8)} }

func (g *slowGate) InterceptSpawn(_ context.Context, agentID, _ string, _ map[string]any) bool {
	g.asked <- agentID
	return <-g.let
}

// slowManager has starts wait for their policy.
func slowManager(t *testing.T) (*AgentManager, *slowGate, string) {
	t.Helper()
	m := testManager(t, sleepCmd("600"))
	t.Cleanup(func() { m.Close(false) })
	gate := newSlowGate()
	m.PM.SetPolicyGate(gate)
	return m, gate, writeConfig(t, m, "a.yaml")
}

// A start is carried through when who asked for it is gone, and is waited for by whoever
// ends the agent: no process is left that nobody knows of.
func TestAStartOutlivesWhoAskedForIt(t *testing.T) {
	m, gate, config := slowManager(t)
	ctx, leave := context.WithCancel(context.Background())
	asked := make(chan error, 1)
	go func() {
		_, err := m.SpawnAgent(ctx, config, "a")
		asked <- err
	}()
	<-gate.asked
	leave()
	if err := <-asked; !errors.Is(err, context.Canceled) {
		t.Fatalf("who left hears %v", err)
	}
	if _, err := m.SpawnAgent(context.Background(), config, "a"); err == nil || err.Error() != "Agent a is already running" {
		t.Errorf("a second start: %v", err)
	}
	if _, err := m.SpawnAgent(ctx, config, "b"); !errors.Is(err, context.Canceled) {
		t.Errorf("a start for somebody who is gone: %v", err)
	}
	m.MaxAgents = 1
	if _, err := m.SpawnAgent(context.Background(), config, "b"); err == nil || err.Error() != "Max agents (1) reached" {
		t.Errorf("one more than there may be, with one that is being started: %v", err)
	}
	killed := make(chan struct{})
	go func() {
		m.KillAgent("a")
		close(killed)
	}()
	select {
	case <-killed:
		t.Fatal("ended before it was started")
	case <-time.After(50 * time.Millisecond):
	}
	gate.let <- true
	<-killed
	if state := m.agentState("a"); state != "stopped" || m.hasProcess("a") {
		t.Errorf("a is %q", state)
	}
}

// A batch is cancelled while one of it is being started: that one runs, and the others
// become stopped.
func TestCancelSpawnWaitsForTheOneThatIsBeingStarted(t *testing.T) {
	m, gate, config := slowManager(t)
	m.PM.StartSpawnSwarm([]string{config, config}, 1, 0, true, "random", "")
	<-gate.asked
	gate.let <- true
	if first := <-gate.asked; first != "agent_001" {
		t.Fatalf("the second is %s", first)
	}
	time.AfterFunc(50*time.Millisecond, func() { gate.let <- true })
	if !m.PM.CancelSpawn() {
		t.Error("nothing was cancelled")
	}
	if a, b := m.agentState("agent_000"), m.agentState("agent_001"); a != "running" || b != "running" {
		t.Errorf("they are %q and %q", a, b)
	}
	if m.PM.CancelSpawn() {
		t.Error("something was cancelled twice")
	}
}

// An agent restarts once, however often it is told, and not at all once the manager ends.
func TestAnAgentWaitsForOneRestart(t *testing.T) {
	m := testManager(t, sleepCmd("600"))
	started := make(chan string, 4)
	again := func(name string) func(ctx context.Context) {
		return func(ctx context.Context) {
			started <- name
			<-ctx.Done()
		}
	}
	m.PM.restartWith("a", again("first"))
	m.PM.restartWith("a", again("second"))
	if name := <-started; name != "first" {
		t.Errorf("the %s waits", name)
	}
	a := newAgentStatus("a")
	a.State = "completed"
	m.Agents["a"] = a
	if res := m.PruneDead(); res["pruned"] != 0 {
		t.Errorf("one that is to restart was pruned: %v", res)
	}
	m.PM.cancelRestarts("b")
	m.PM.cancelRestarts("a")
	if res := m.PruneDead(); res["pruned"] != 1 {
		t.Errorf("one that has finished was not pruned: %v", res)
	}
	m.PM.restartWith("b", func(context.Context) {})
	waitFor(t, "the restart to be over", func() bool {
		m.mu.Lock()
		defer m.mu.Unlock()
		return !m.PM.isComing("b")
	})
	m.Close(false)
	m.PM.restartWith("a", again("third"))
	select {
	case name := <-started:
		t.Errorf("the %s waits", name)
	case <-time.After(20 * time.Millisecond):
	}
	if _, err := m.SpawnAgent(context.Background(), writeConfig(t, m, "a.yaml"), "a"); err == nil || !strings.Contains(err.Error(), "shutting down") {
		t.Errorf("a start after the end: %v", err)
	}
}

// Of a batch and of a size those are started there is room for by then.
func TestAgentsBeyondTheLimitAreNotStarted(t *testing.T) {
	m := testManager(t, sleepCmd("600"))
	t.Cleanup(func() { m.Close(false) })
	config := writeConfig(t, m, "a.yaml")
	m.MaxAgents = 1
	ids, err := m.PM.SpawnSwarm(context.Background(), []string{config, config}, 2, 0, "random", "")
	if err != nil || len(ids) != 1 || len(m.Agents) != 1 {
		t.Errorf("started %v of %d (%v)", ids, len(m.Agents), err)
	}
	m.DesiredAgents = 3
	m.PM.lookAtAll()
	m.PM.waitForLaunches()
	if len(m.Agents) != 1 {
		t.Errorf("%d agents", len(m.Agents))
	}
	tools := NewManagerTools(m)
	if said := tools.SwarmSetDesired(2); said["error"] != "count must be <= max agents (1)" {
		t.Errorf("a size: %v", said)
	}
	if said := tools.SwarmSpawnBatch([]string{config, config}, 1, 0, "random", ""); said["error"] != "config_paths must not exceed max agents (1)" {
		t.Errorf("a batch: %v", said)
	}
	if m.DesiredAgents != 3 {
		t.Errorf("the size became %d", m.DesiredAgents)
	}
}

// A count is read as the reference reads one, and never becomes a small one by being too
// large.
func TestWholeNumbers(t *testing.T) {
	for _, row := range []struct {
		value any
		want  int
		ok    bool
	}{
		{true, 1, true},
		{false, 0, true},
		{-1.9, -1, true},
		{1e300, math.MaxInt32, true},
		{-1e300, -math.MaxInt32, true},
		{" 7 ", 7, true},
		{"99999999999999999999", math.MaxInt, true},
		{"", 0, false},
		{nil, 0, false},
		{map[string]any{}, 0, false},
	} {
		if got, ok := wholeNumber(row.value); got != row.want || ok != row.ok {
			t.Errorf("%v is %d, %v", row.value, got, ok)
		}
	}
}

// One that has not waited for long is left to who queued it.
func TestAQueuedAgentIsLeftAloneAtFirst(t *testing.T) {
	m := testManager(t, sleepCmd("600"))
	m.PM.queueAgent("a", writeConfig(t, m, "a.yaml"))
	m.PM.lookAtAll()
	m.PM.lookAtAll()
	m.PM.waitForLaunches()
	if state := m.agentState("a"); state != "queued" {
		t.Errorf("it is %s", state)
	}
}
