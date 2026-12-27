//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"bytes"
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// securityCorpus decodes one section of a security_*_golden.json corpus,
// recorded from the reference beside the TypeScript port.
func securityCorpus(t *testing.T, name, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_" + name + "_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], into); err != nil {
		t.Fatalf("%s: %v", section, err)
	}
	if reflect.ValueOf(into).Elem().Len() == 0 {
		t.Fatalf("%s has no rows", section)
	}
}

// TestWebhookSpawnAllowCorpus: only the JSON literal true lets an agent spawn.
func TestWebhookSpawnAllowCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		Body    string
		Allowed bool
	}
	securityCorpus(t, "identity", "webhook_allow", &rows)
	for _, row := range rows {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(row.Body))
		}))
		got := NewWebhookAgentSpawnPolicyGate(srv.URL, "", 2, nil).InterceptSpawn(context.Background(), "a", "c", nil)
		srv.Close()
		if got != row.Allowed {
			t.Errorf("%s: %s allowed = %v", row.Name, row.Body, got)
		}
	}
}

// TestSpawnPolicyCorpus: only a 200 that the webhook itself gives, no longer than
// may be, lets an agent spawn.
func TestSpawnPolicyCorpus(t *testing.T) {
	var rows []struct {
		Status   int
		Headers  map[string]string
		Body     string
		PaddedTo int `json:"padded_to"`
		Requests int
		Allowed  bool
	}
	securityCorpus(t, "platform", "spawn_policy", &rows)
	for _, row := range rows {
		requests := 0
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			requests++
			for name, value := range row.Headers {
				w.Header().Set(name, value)
			}
			w.WriteHeader(row.Status)
			_, _ = w.Write([]byte(row.Body + strings.Repeat(" ", max(0, row.PaddedTo-len(row.Body)))))
		}))
		got := NewWebhookAgentSpawnPolicyGate(srv.URL, "", 2, nil).InterceptSpawn(context.Background(), "a", "c", nil)
		srv.Close()
		if got != row.Allowed || requests != row.Requests {
			t.Errorf("%d %s of %d bytes: allowed = %v after %d requests", row.Status, row.Body, row.PaddedTo, got, requests)
		}
	}
}

// TestSignedSpawnPolicyCorpus: with a secret configured, only an answer under a
// fresh signature over its own bytes lets an agent spawn.
func TestSignedSpawnPolicyCorpus(t *testing.T) {
	var corpus struct {
		Section struct {
			Now    float64
			Secret string
			Cases  []struct {
				Name    string
				Headers map[string]string
				Body    string
				Allowed bool
			}
		} `json:"spawn_policy_signed"`
	}
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_platform_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Section.Cases) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Section.Cases), err)
	}
	for _, row := range corpus.Section.Cases {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			for name, value := range row.Headers {
				w.Header().Set(name, value)
			}
			_, _ = w.Write([]byte(row.Body))
		}))
		gate := NewWebhookAgentSpawnPolicyGate(srv.URL, corpus.Section.Secret, 2, nil)
		gate.now = func() float64 { return corpus.Section.Now }
		got := gate.InterceptSpawn(context.Background(), "a", "c", nil)
		srv.Close()
		if got != row.Allowed {
			t.Errorf("%s: allowed = %v", row.Name, got)
		}
	}
}

// An operator has to be able to see why no agent spawns, and to paste that
// anywhere.
func TestAFailedSpawnPolicyIsLogged(t *testing.T) {
	var log bytes.Buffer
	gate := NewWebhookAgentSpawnPolicyGate("http://ops:hunter2@169.254.169.254/spawn?key=hunter2", "", 2, nil)
	gate.logger = diagnostics.Protect(slog.New(slog.NewTextHandler(&log, nil)))
	if gate.InterceptSpawn(context.Background(), "a", "c", nil) {
		t.Error("a webhook that cannot be asked allowed a spawn")
	}
	if text := log.String(); !strings.Contains(text, "spawn_policy_webhook_failed") ||
		strings.Contains(text, "169.254.169.254") || strings.Contains(text, "hunter2") {
		t.Error(text)
	}
}

func diagnosticFixture(t *testing.T) map[string]string {
	t.Helper()
	var fixture map[string]string
	raw, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "manager_diagnostics.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &fixture); err != nil {
		t.Fatal(err)
	}
	return fixture
}

func TestForeignPageDiagnostics(t *testing.T) {
	fixture := diagnosticFixture(t)
	var log bytes.Buffer
	logger := slog.New(slog.NewTextHandler(&log, nil))
	handler := refuseForeignPages(nil, false, http.NotFoundHandler(), logger)
	request := httptest.NewRequest(http.MethodGet, fixture["path"], nil)
	request.Header.Set("Origin", "null")
	response := httptest.NewRecorder()
	handler.ServeHTTP(response, request)
	if response.Code != http.StatusForbidden || !strings.Contains(log.String(), fixture["refusal_event"]) ||
		!strings.Contains(log.String(), "origin not allowed") || strings.Contains(log.String(), fixture["marker"]) {
		t.Error("unexpected refusal diagnostic", response.Code, log.String())
	}
}

func TestWorkerConfigDiagnostics(t *testing.T) {
	fixture := diagnosticFixture(t)
	var log bytes.Buffer
	m := testManager(t, nil)
	m.PM.logger = slog.New(slog.NewTextHandler(&log, nil))
	missing := filepath.Join(t.TempDir(), fixture["marker"]+".yaml")
	worker, _ := m.PM.loadWorkerType(missing)
	if worker != "default" || !strings.Contains(log.String(), "worker_type_read_failed") ||
		strings.Contains(log.String(), fixture["marker"]) {
		t.Error("unexpected worker config diagnostic", log.String())
	}
}

func TestPolicyDiagnosticFields(t *testing.T) {
	fixture := diagnosticFixture(t)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("incomplete"))
	}))
	defer srv.Close()
	var log bytes.Buffer
	gate := NewWebhookAgentSpawnPolicyGate(srv.URL+fixture["path"], "", 2, nil)
	gate.logger = slog.New(slog.NewTextHandler(&log, nil))
	if gate.InterceptSpawn(context.Background(), "a", "c", nil) {
		t.Error("invalid policy reply allowed a spawn")
	}
	if text := log.String(); !strings.Contains(text, fixture["policy_event"]) ||
		strings.Contains(text, fixture["marker"]) || strings.Contains(text, srv.URL) {
		t.Error(text)
	}
}

// TestAgentIDCorpus: an agent id names a log file and is a worker argument, so
// anything but a plain word is refused before a process or a file exists.
func TestAgentIDCorpus(t *testing.T) {
	var rows []struct {
		ID       string
		Accepted bool
	}
	securityCorpus(t, "platform", "agent_ids", &rows)
	for _, row := range rows {
		m := testManager(t, scriptCmd("exit 0"))
		_, err := m.PM.SpawnAgent(context.Background(), writeConfig(t, m, "agent.yaml"), row.ID)
		if (err == nil) != row.Accepted {
			t.Errorf("%q: %v, want accepted = %v", row.ID, err, row.Accepted)
		}
		if _, statErr := os.Stat(m.Config.LogDir); row.Accepted == os.IsNotExist(statErr) {
			t.Errorf("%q: log directory: %v", row.ID, statErr)
		}
	}
}

// bystander starts a process the manager knows nothing of and returns its pid
// and a check that it is still running.
func bystander(t *testing.T) (int, func() bool) {
	t.Helper()
	cmd := exec.Command("sleep", "30")
	cmd.SysProcAttr = newSysProcAttr()
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	exited := make(chan struct{})
	go func() { _ = cmd.Wait(); close(exited) }()
	t.Cleanup(func() { _ = cmd.Process.Kill(); <-exited })
	return cmd.Process.Pid, func() bool {
		select {
		case <-exited:
			return false
		case <-time.After(200 * time.Millisecond):
			return true
		}
	}
}

// TestAgentStopCorpus: only a process the manager started is signalled. The pid
// in the agent record is the worker's own claim, so a claim that names another
// process (the corpus's 4242, a live bystander here) must not reach it, whether
// the agent is killed or respawned for being bust.
func TestAgentStopCorpus(t *testing.T) {
	var rows []struct {
		Name        string
		SpawnedPID  *int `json:"spawned_pid"`
		ReportedPID int  `json:"reported_pid"`
		Signalled   []struct {
			PID    int
			Signal string
		}
		State string
	}
	securityCorpus(t, "platform", "agent_stop", &rows)
	stops := map[string]func(*AgentManager){
		"kill": func(m *AgentManager) { m.PM.KillAgent("agent_001") },
		"bust": func(m *AgentManager) { m.PM.handleBustRespawn() },
	}
	for _, row := range rows {
		for how, stop := range stops {
			m := testManager(t, nil)
			m.BustRespawn = true
			agent := newAgentStatus("agent_001")
			agent.State = "running"
			agent.Extra["activity_context"] = "bust"
			agent.PID = intPtr(row.ReportedPID)
			alive := func() bool { return true }
			if row.ReportedPID == 4242 {
				var pid int
				pid, alive = bystander(t)
				agent.PID = intPtr(pid)
			}
			m.Agents["agent_001"] = agent
			proc := &fakeProc{}
			if row.SpawnedPID != nil {
				proc.pid = *row.SpawnedPID
				m.Processes["agent_001"] = proc
			}
			stop(m)
			sent := proc.sent()
			if len(sent) != len(row.Signalled) || (len(sent) == 1 && (sent[0] != syscall.SIGTERM || row.Signalled[0].Signal != "SIGTERM" || row.Signalled[0].PID != proc.pid)) {
				t.Errorf("%s (%s): signalled %v, want %v", row.Name, how, sent, row.Signalled)
			}
			if !alive() {
				t.Errorf("%s (%s): a process the manager never started was killed", row.Name, how)
			}
			if got := m.agentState("agent_001"); got != row.State {
				t.Errorf("%s (%s): state %q, want %q", row.Name, how, got, row.State)
			}
		}
	}
}
