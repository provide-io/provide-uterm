//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"bytes"
	"context"
	"encoding/json"
	"maps"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/coder/websocket"
)

const placeOfConfigs = "{configs}"

type fleetStep struct {
	Do      string
	Method  string
	Path    string
	Query   map[string]string
	Headers map[string]string
	Body    any
	Status  int
	Answer  map[string]any
	Open    bool
	Closed  int
	Count   int
	Agent   string
	State   string
	Watched bool
	Seconds float64
	Fleet   map[string]any
	Agents  map[string]map[string]any
	Running int `json:"still_running"`
	Saved   map[string]any
}

type fleetCorpus struct {
	Workers   map[string]*int
	Configs   map[string]string
	Links     map[string]string
	Host      string
	Scenarios []struct {
		Name   string
		Config map[string]any
		Env    map[string]string
		State  map[string]any
		Steps  []fleetStep
	}
	Tools []struct {
		Tool          string
		Args          map[string]any
		Method        string
		Target        string
		Body          any
		Authorization string
	}
}

func readFleetCorpus(t *testing.T) fleetCorpus {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/manager_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus fleetCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Scenarios) == 0 || len(corpus.Tools) == 0 {
		t.Fatal("the corpus is empty")
	}
	return corpus
}

// fleetRun is one scenario that is being gone through.
type fleetRun struct {
	t         *testing.T
	corpus    fleetCorpus
	directory string
	config    map[string]any
	env       map[string]string
	server    *Server
	web       *httptest.Server
	pids      map[int]bool
}

func (r *fleetRun) start() {
	r.t.Helper()
	cfg := DefaultManagerConfig()
	kept := map[string]any{
		"state_file": filepath.Join(r.directory, "state.json"), "log_dir": filepath.Join(r.directory, "logs"),
		"timeseries_dir": filepath.Join(r.directory, "metrics"), "spawn_config_dir": filepath.Join(r.directory, "configs"),
	}
	maps.Copy(kept, r.config)
	settings, _ := json.Marshal(kept)
	if err := json.Unmarshal(settings, &cfg); err != nil {
		r.t.Fatal(err)
	}
	registry := map[string]WorkerRegistryEntry{}
	for kind := range r.corpus.Workers {
		registry[kind] = fakeEntry{module: kind, wtypeName: kind}
	}
	server, handler, err := CreateManagerApp(cfg, AppOptions{
		WorkerRegistry: registry, Getenv: func(name string) string { return r.env[name] },
	})
	if err != nil {
		r.t.Fatal(err)
	}
	server.M.PM.SpawnCommand = func(kind, _, _ string) []string {
		if code := r.corpus.Workers[kind]; code != nil {
			return []string{"sh", "-c", "exit " + strconv.Itoa(*code)}
		}
		return []string{"sleep", "600"}
	}
	r.server, r.web = server, httptest.NewServer(handler)
}

func (r *fleetRun) end(save bool) {
	r.web.Close()
	r.server.M.Close(save)
}

// placed is value with the directory in it.
func (r *fleetRun) placed(value any) []byte {
	raw, _ := json.Marshal(value)
	return []byte(strings.ReplaceAll(string(raw), placeOfConfigs, filepath.Join(r.directory, "configs")))
}

var fleetTimes = map[string]bool{
	"last_update_time": true, "started_at": true, "stopped_at": true, "completed_at": true,
	"queued_at": true, "updated_at": true, "error_timestamp": true,
}

// masked is value without what differs from one run to the next.
func (r *fleetRun) masked(value any, name string) any {
	switch v := value.(type) {
	case map[string]any:
		out := map[string]any{}
		for key, one := range v {
			out[key] = r.masked(one, key)
		}
		return out
	case []any:
		out := []any{}
		for _, one := range v {
			out = append(out, r.masked(one, ""))
		}
		return out
	case string:
		return strings.ReplaceAll(v, filepath.Join(r.directory, "configs"), placeOfConfigs)
	case float64:
		if name == "pid" && v != 0 {
			r.pids[int(v)] = true
			return "<pid>"
		}
		if fleetTimes[name] && v != 0 {
			return "<time>"
		}
	}
	return value
}

func (r *fleetRun) ask(step fleetStep) (int, map[string]any) {
	r.t.Helper()
	target := r.web.URL + step.Path
	if len(step.Query) > 0 {
		query := url.Values{}
		for name, value := range step.Query {
			query.Set(name, strings.ReplaceAll(value, placeOfConfigs, filepath.Join(r.directory, "configs")))
		}
		target += "?" + query.Encode()
	}
	req, err := http.NewRequest(step.Method, target, bytes.NewReader(nil))
	if err != nil {
		r.t.Fatal(err)
	}
	if step.Body != nil {
		req, _ = http.NewRequest(step.Method, target, bytes.NewReader(r.placed(step.Body)))
	}
	req.Host = r.corpus.Host
	for name, value := range step.Headers {
		if name == "host" {
			req.Host = value
			continue
		}
		req.Header.Set(name, value)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		r.t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }()
	var answer map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&answer); err != nil {
		r.t.Fatalf("%s %s: %v", step.Method, step.Path, err)
	}
	return resp.StatusCode, answer
}

func (r *fleetRun) socket(step fleetStep) fleetStep {
	r.t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	options := &websocket.DialOptions{Host: r.corpus.Host, HTTPHeader: http.Header{}}
	for name, value := range step.Headers {
		if name == "host" {
			options.Host = value
			continue
		}
		options.HTTPHeader.Set(name, value)
	}
	conn, resp, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(r.web.URL, "http")+step.Path, options)
	if err != nil {
		if resp == nil {
			r.t.Fatal(err)
		}
		return fleetStep{Status: resp.StatusCode}
	}
	defer func() { _ = conn.CloseNow() }()
	ended := make(chan error, 1)
	go func() {
		_, _, err := conn.Read(ctx)
		ended <- err
	}()
	if conn.Ping(ctx) == nil {
		return fleetStep{Open: true}
	}
	return fleetStep{Closed: int(websocket.CloseStatus(<-ended))}
}

func (r *fleetRun) fleet() (map[string]any, map[string]map[string]any) {
	r.t.Helper()
	headers := map[string]string{}
	if token := r.env[r.server.M.Config.AuthTokenEnvVar]; token != "" {
		headers["authorization"] = "Bearer " + token
	}
	_, status := r.ask(fleetStep{Method: "GET", Path: "/swarm/status", Headers: headers})
	counts := map[string]any{}
	for _, name := range []string{"total_agents", "running", "completed", "errors", "stopped", "desired_agents", "swarm_paused"} {
		counts[name] = status[name]
	}
	agents := map[string]map[string]any{}
	rows, _ := status["agents"].([]any)
	for _, row := range rows {
		agent := row.(map[string]any)
		told := map[string]any{}
		for _, name := range []string{"state", "config", "paused", "exit_reason", "error_message", "error_type"} {
			told[name] = r.masked(agent[name], name)
		}
		agents[agent["agent_id"].(string)] = told
	}
	return counts, agents
}

func (r *fleetRun) until(step fleetStep) {
	r.t.Helper()
	for deadline := time.Now().Add(30 * time.Second); r.server.M.agentState(step.Agent) != step.State; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			r.t.Fatalf("%s never became %s, but is %q", step.Agent, step.State, r.server.M.agentState(step.Agent))
		}
		if step.Watched {
			r.server.M.PM.lookAtAll()
		}
	}
}

func (r *fleetRun) stop() (int, map[string]any) {
	r.t.Helper()
	r.server.M.mu.Lock()
	for _, process := range r.server.M.Processes {
		r.pids[process.PID()] = true
	}
	r.server.M.mu.Unlock()
	r.end(true)
	running := 0
	for pid := range r.pids {
		if process, err := os.FindProcess(pid); err == nil && process.Signal(syscall.Signal(0)) == nil {
			running++
		}
	}
	raw, err := os.ReadFile(filepath.Join(r.directory, "state.json"))
	if err != nil {
		r.t.Fatal(err)
	}
	var state map[string]any
	if err := json.Unmarshal(raw, &state); err != nil {
		r.t.Fatal(err)
	}
	states := map[string]any{}
	for id, agent := range state["agents"].(map[string]any) {
		states[id] = agent.(map[string]any)["state"]
	}
	return running, map[string]any{
		"desired_agents": state["desired_agents"], "swarm_paused": state["swarm_paused"],
		"bust_respawn": state["bust_respawn"], "states": states,
	}
}

func (r *fleetRun) take(number int, step fleetStep) {
	r.t.Helper()
	switch step.Do {
	case "ask":
		status, answer := r.ask(step)
		if got := r.masked(answer, ""); status != step.Status || !reflect.DeepEqual(got, any(step.Answer)) {
			r.t.Errorf("step %d, %s %s:\n got %d %v\nwant %d %v", number, step.Method, step.Path, status, got, step.Status, step.Answer)
		}
	case "socket":
		if got := r.socket(step); got.Status != step.Status || got.Open != step.Open || got.Closed != step.Closed {
			r.t.Errorf("step %d, %s %v: status %d, open %v, closed %d", number, step.Path, step.Headers, got.Status, got.Open, got.Closed)
		}
	case "fleet":
		fleet, agents := r.fleet()
		if !reflect.DeepEqual(fleet, step.Fleet) || !reflect.DeepEqual(agents, step.Agents) {
			r.t.Errorf("step %d, the fleet:\n got %v %v\nwant %v %v", number, fleet, agents, step.Fleet, step.Agents)
		}
	case "rounds":
		for range step.Count {
			r.server.M.PM.lookAtAll()
		}
	case "until":
		r.until(step)
	case "wait":
		time.Sleep(time.Duration(step.Seconds * float64(time.Second)))
	case "forget_queue":
		r.server.M.PM.mu.Lock()
		r.server.M.PM.queuedLaunchDelay = 0
		r.server.M.PM.mu.Unlock()
	case "stop":
		if running, saved := r.stop(); running != step.Running || !reflect.DeepEqual(saved, step.Saved) {
			r.t.Errorf("step %d: %d still running, saved %v, want %d and %v", number, running, saved, step.Running, step.Saved)
		}
	case "start":
		r.start()
	default:
		r.t.Fatalf("step %d: nobody knows how to %q", number, step.Do)
	}
}

// TestFleetCorpus goes through what is asked of the manager, and what becomes of its
// agents.
func TestFleetCorpus(t *testing.T) {
	corpus := readFleetCorpus(t)
	for _, scenario := range corpus.Scenarios {
		t.Run(scenario.Name, func(t *testing.T) {
			directory, err := filepath.EvalSymlinks(t.TempDir())
			if err != nil {
				t.Fatal(err)
			}
			configs := filepath.Join(directory, "configs")
			if err := os.Mkdir(configs, 0o700); err != nil {
				t.Fatal(err)
			}
			files := map[string]string{filepath.Join(directory, "outside.yaml"): corpus.Configs["idle.yaml"]}
			for name, text := range corpus.Configs {
				files[filepath.Join(configs, name)] = text
			}
			run := &fleetRun{
				t: t, corpus: corpus, directory: directory, config: scenario.Config, env: scenario.Env, pids: map[int]bool{},
			}
			if scenario.State != nil {
				files[filepath.Join(directory, "state.json")] = string(run.placed(scenario.State))
			}
			for path, text := range files {
				if err := os.WriteFile(path, []byte(text), 0o600); err != nil {
					t.Fatal(err)
				}
			}
			for name, target := range corpus.Links {
				if err := os.Symlink(target, filepath.Join(configs, name)); err != nil {
					t.Fatal(err)
				}
			}
			run.start()
			t.Cleanup(func() { run.end(false) })
			for number, step := range scenario.Steps {
				// Batch registration runs in the background. A removal immediately
				// after an accepted batch exercises cancellation of a queued agent.
				if number > 0 && step.Method == http.MethodDelete && strings.HasPrefix(step.Path, "/agent/") {
					prev := scenario.Steps[number-1]
					if prev.Path == "/swarm/spawn-batch" && prev.Status == http.StatusOK {
						run.until(fleetStep{Agent: strings.TrimPrefix(step.Path, "/agent/"), State: "queued"})
					}
				}
				run.take(number, step)
			}
		})
	}
}
