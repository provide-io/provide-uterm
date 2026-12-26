//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestProcessCorpus replays managerprocess_golden: the numbers in agents' ids, which id
// is next, and which tokens a worker is given.
func TestProcessCorpus(t *testing.T) {
	var corpus struct {
		OperatorVar string `json:"operator_var"`
		WorkerVar   string `json:"worker_var"`
		Parsed      []struct {
			ID    string
			Index *int
		}
		Allocations []struct {
			Name                         string
			Agents, Processes, Allocated []string
			NextIndex                    int `json:"next_index"`
		}
		Scoped []struct {
			Name        string
			Env, Scoped map[string]string
			AgentID     string `json:"agent_id"`
			WorkerToken string `json:"worker_token"`
		}
		Derived map[string]string
	}
	sharedcorpus.Read(t, "managerprocess", &corpus)
	if len(corpus.Parsed) == 0 || len(corpus.Allocations) == 0 || len(corpus.Scoped) == 0 || len(corpus.Derived) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Parsed {
		if index, ok := parseAgentIndex(row.ID); ok != (row.Index != nil) || ok && index != *row.Index {
			t.Errorf("%q: %d, %t", row.ID, index, ok)
		}
	}
	for _, row := range corpus.Allocations {
		m := testManager(t, nil)
		for _, id := range row.Agents {
			m.Agents[id] = &AgentStatus{}
		}
		for _, id := range row.Processes {
			m.Processes[id] = nil
		}
		if next := m.PM.SyncNextAgentIndex(); next != row.NextIndex {
			t.Errorf("%s: %d is next, want %d", row.Name, next, row.NextIndex)
		}
		for _, want := range row.Allocated {
			if got := m.PM.AllocateAgentID(); got != want {
				t.Errorf("%s: %s, want %s", row.Name, got, want)
			}
		}
	}
	for _, row := range corpus.Scoped {
		m := testManager(t, nil)
		m.Config.AuthTokenEnvVar, m.Config.AuthWorkerTokenEnvVar = corpus.OperatorVar, corpus.WorkerVar
		m.PM.getenv = func(name string) string {
			if name != corpus.WorkerVar {
				t.Errorf("asked for %s", name)
			}
			return row.WorkerToken
		}
		m.PM.scopeWorkerTokens(row.Env, row.AgentID)
		sharedcorpus.Same(t, row.Name, row.Env, row.Scoped)
	}
	for agent, want := range corpus.Derived {
		if got := deriveAgentToken("fleet-secret", agent); got != want {
			t.Errorf("%s: %s", agent, got)
		}
	}
}
