//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestGetSwarmStatusCounts(t *testing.T) {
	m := testManager(t, nil)
	add := func(id, state string) {
		a := newAgentStatus(id)
		a.State = state
		m.Agents[id] = a
	}
	add("agent_001", "running")
	add("agent_002", "completed")
	add("agent_003", "error")
	add("agent_004", "stopped")
	add("agent_005", "blocked")
	st := m.GetSwarmStatus()
	if st.TotalAgents != 5 {
		t.Fatalf("total = %d", st.TotalAgents)
	}
	// running counts running + blocked; errors counts error + blocked.
	if st.Running != 2 || st.Completed != 1 || st.Errors != 2 || st.Stopped != 1 {
		t.Fatalf("counts running=%d completed=%d errors=%d stopped=%d", st.Running, st.Completed, st.Errors, st.Stopped)
	}
}

func TestPauseResumePruneFleet(t *testing.T) {
	m := testManager(t, nil)
	a := newAgentStatus("agent_001")
	a.State = "running"
	m.Agents["agent_001"] = a
	dead := newAgentStatus("agent_002")
	dead.State = "error"
	m.Agents["agent_002"] = dead

	if res := m.PauseSwarm(); res["affected"].(int) != 1 {
		t.Fatalf("pause affected = %v", res["affected"])
	}
	if !m.SwarmPaused || !a.Paused {
		t.Fatal("swarm/agent should be paused")
	}
	if res := m.ResumeSwarm(); res["resumed"].(int) != 1 {
		t.Fatalf("resume = %v", res["resumed"])
	}
	if res := m.PruneDead(); res["pruned"].(int) != 1 {
		t.Fatalf("pruned = %v", res["pruned"])
	}
	if _, ok := m.Agents["agent_002"]; ok {
		t.Fatal("dead agent should be pruned")
	}
}

func TestStatePersistRoundTrip(t *testing.T) {
	m := testManager(t, nil)
	m.DesiredAgents = 3
	m.SwarmPaused = true
	a := newAgentStatus("agent_001")
	a.State = "running" // should be downgraded to stopped on restore
	m.Agents["agent_001"] = a
	m.writeState(m.snapshotState())

	// Fresh manager loads the persisted state.
	m2 := NewAgentManager(m.Config, nil, nil)
	m2.PM = NewAgentProcessManager(m2, nil, m.Config.LogDir)
	m2.LoadState()
	if m2.DesiredAgents != 3 || !m2.SwarmPaused {
		t.Fatalf("restored desired=%d paused=%v", m2.DesiredAgents, m2.SwarmPaused)
	}
	if m2.agentState("agent_001") != "stopped" {
		t.Fatalf("running agent should restore as stopped, got %q", m2.agentState("agent_001"))
	}
}

func TestStartBackgroundStops(t *testing.T) {
	m := testManager(t, nil)
	m.Config.SaveIntervalS = 0.05
	m.HealthCheckInterval = 0
	ctx, cancel := context.WithCancel(context.Background())
	var wg sync.WaitGroup
	m.StartBackground(ctx, &wg)
	time.Sleep(80 * time.Millisecond)
	cancel()
	doneCh := make(chan struct{})
	go func() { wg.Wait(); close(doneCh) }()
	select {
	case <-doneCh:
	case <-time.After(3 * time.Second):
		t.Fatal("background loops did not stop")
	}
	// State file should have been written by the save loop.
	if _, err := os.Stat(m.StateFile); err != nil {
		t.Fatalf("state file not written: %v", err)
	}
}

func TestSnapshotStateSerializable(t *testing.T) {
	m := testManager(t, nil)
	m.Agents["agent_001"] = newAgentStatus("agent_001")
	if _, err := json.Marshal(m.snapshotState()); err != nil {
		t.Fatalf("snapshot not serializable: %v", err)
	}
}

func TestStateFilePrivacy(t *testing.T) {
	var row struct {
		Name, Content, Mode string
		Neighbors           []string
	}
	data, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "manager_state.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, &row); err != nil {
		t.Fatal(err)
	}
	mode, err := strconv.ParseUint(row.Mode, 8, 32)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	m := testManager(t, nil)
	m.StateFile = filepath.Join(dir, row.Name)
	for _, name := range row.Neighbors {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(row.Content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	m.writeState(m.snapshotState())
	m.writeState(m.snapshotState())
	for _, name := range row.Neighbors {
		got, err := os.ReadFile(filepath.Join(dir, name))
		if err != nil || string(got) != row.Content {
			t.Errorf("changed neighboring file %s: %v", name, err)
		}
	}
	if runtime.GOOS != "windows" {
		check := func() {
			info, err := os.Stat(m.StateFile)
			if err != nil {
				t.Fatal(err)
			}
			if info.Mode().Perm() != os.FileMode(mode) {
				t.Errorf("state permissions %o", info.Mode().Perm())
			}
		}
		check()
		if err := os.Chmod(m.StateFile, 0o644); err != nil {
			t.Fatal(err)
		}
		m.LoadState()
		check()
	}
}
