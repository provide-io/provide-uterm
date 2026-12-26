//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"
)

// called has the tools do what a model asked for by name.
func called(tools *RemoteTools, name string, args map[string]any) map[string]any {
	ctx := context.Background()
	id := strOf(args["agent_id"])
	switch name {
	case "swarm_status":
		return tools.SwarmStatus(ctx, false)
	case "swarm_spawn_batch":
		// What the tool takes when a model does not say.
		batch := map[string]any{"group_size": 5.0, "group_delay": 12.0, "name_style": "random", "name_base": ""}
		for key, value := range args {
			batch[key] = value
		}
		var paths []string
		for _, path := range args["config_paths"].([]any) {
			paths = append(paths, path.(string))
		}
		return tools.SwarmSpawnBatch(ctx, paths, asInt(batch["group_size"]), floatOf(batch["group_delay"]),
			strOf(batch["name_style"]), strOf(batch["name_base"]))
	case "swarm_pause":
		return tools.SwarmPause(ctx)
	case "swarm_resume":
		return tools.SwarmResume(ctx)
	case "swarm_kill_all":
		return tools.SwarmKillAll(ctx)
	case "swarm_clear":
		return tools.SwarmClear(ctx)
	case "swarm_prune":
		return tools.SwarmPrune(ctx)
	case "swarm_set_desired":
		return tools.SwarmSetDesired(ctx, asInt(args["count"]))
	case "agent_list":
		return tools.AgentList(ctx, strOf(args["state"]))
	case "agent_status":
		return tools.AgentStatus(ctx, id)
	case "agent_kill":
		return tools.AgentKill(ctx, id)
	case "agent_pause":
		return tools.AgentPause(ctx, id)
	case "agent_resume":
		return tools.AgentResume(ctx, id)
	case "agent_restart":
		return tools.AgentRestart(ctx, id)
	case "agent_events":
		return tools.AgentEvents(ctx, id)
	}
	return map[string]any{"error": "there is no tool " + name}
}

// TestRemoteToolsCorpus: what each tool sends to a manager that wants a token.
func TestRemoteToolsCorpus(t *testing.T) {
	for _, row := range readFleetCorpus(t).Tools {
		var method, target, authorization string
		var body any
		manager := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			method, target, authorization = r.Method, r.RequestURI, r.Header.Get("Authorization")
			if raw, _ := io.ReadAll(r.Body); len(raw) > 0 {
				_ = json.Unmarshal(raw, &body)
			}
			_, _ = w.Write([]byte("{}"))
		}))
		said := called(NewRemoteTools(manager.URL, "operator"), row.Tool, row.Args)
		manager.Close()
		if len(said) != 0 {
			t.Errorf("%s %v said %v", row.Tool, row.Args, said)
		}
		if method != row.Method || target != row.Target || authorization != row.Authorization || !reflect.DeepEqual(body, row.Body) {
			t.Errorf("%s %v sent %s %s %v as %q", row.Tool, row.Args, method, target, body, authorization)
		}
	}
}

// The tools reach a manager that wants a token.
func TestRemoteToolsReachAManager(t *testing.T) {
	m := testManager(t, sleepCmd("600"))
	config := m.Config
	config.StateFile = ""
	server, handler, err := CreateManagerApp(config, AppOptions{
		WorkerRegistry: map[string]WorkerRegistryEntry{"default": fakeEntry{module: "worker", wtypeName: "default"}},
		Getenv: func(name string) string {
			return map[string]string{config.AuthTokenEnvVar: "operator"}[name]
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	server.M.PM.SpawnCommand = sleepCmd("600")
	t.Cleanup(func() { server.M.Close(false) })
	web := httptest.NewServer(handler)
	t.Cleanup(web.Close)
	if _, err := server.M.SpawnAgent(context.Background(), writeConfig(t, m, "a.yaml"), "a"); err != nil {
		t.Fatal(err)
	}
	tools := NewRemoteTools(web.URL, "operator")
	for _, id := range []string{"../swarm/kill-all?", "a/restart?", "a/pause#", "..", "a?x", "nobody"} {
		for _, name := range []string{"agent_pause", "agent_kill", "agent_status", "agent_resume", "agent_restart", "agent_events"} {
			if said := called(tools, name, map[string]any{"agent_id": id}); said["error"] == nil {
				t.Errorf("%s of %q: %v", name, id, said)
			}
		}
	}
	if said := tools.AgentStatus(context.Background(), "a"); said["state"] != "running" || said["paused"] != false {
		t.Errorf("a is %v", said)
	}
	tools.AgentTelemetryFields = map[string]struct{}{"pid": {}}
	for include, want := range map[bool]bool{true: true, false: false} {
		agents, _ := tools.SwarmStatus(context.Background(), include)["agents"].([]any)
		if len(agents) != 1 {
			t.Fatalf("%d agents", len(agents))
		}
		if _, has := agents[0].(map[string]any)["pid"]; has != want {
			t.Errorf("with telemetry %v: %v", include, agents)
		}
	}
	for _, token := range []string{"", "another"} {
		if said := NewRemoteTools(web.URL, token).SwarmStatus(context.Background(), true); said["error"] != "Unauthorized" {
			t.Errorf("with the token %q: %v", token, said)
		}
	}
}

// What a tool answers when the manager does not say what is wanted.
func TestRemoteToolsSayWhatWentWrong(t *testing.T) {
	for _, c := range []struct {
		status int
		body   string
		want   map[string]any
	}{
		{http.StatusOK, `[1]`, map[string]any{"value": []any{1.0}}},
		{http.StatusBadRequest, `{"error":"no"}`, map[string]any{"error": "no"}},
		{http.StatusNotFound, `{"detail":"Not Found"}`, map[string]any{"error": "Failed to prune"}},
		{http.StatusBadGateway, `"gone"`, map[string]any{"error": "gone"}},
		{http.StatusTemporaryRedirect, ``, map[string]any{"error": "redirect refused: HTTP 307"}},
		{http.StatusOK, `{`, map[string]any{"error": "unexpected end of JSON input"}},
		{http.StatusOK, strings.Repeat("[", 1000) + strings.Repeat("]", 1000), map[string]any{"error": "the answer nests too deeply"}},
	} {
		manager := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Location", "http://elsewhere.example/")
			w.WriteHeader(c.status)
			_, _ = w.Write([]byte(c.body))
		}))
		if said := NewRemoteTools(manager.URL, "operator").SwarmPrune(context.Background()); !reflect.DeepEqual(said, c.want) {
			t.Errorf("%d %.20s: %v, want %v", c.status, c.body, said, c.want)
		}
		manager.Close()
		if said := NewRemoteTools(manager.URL, "").SwarmPrune(context.Background()); said["error"] == nil ||
			strings.Contains(strOf(said["error"]), manager.URL) {
			t.Errorf("a manager that is gone: %v", said)
		}
	}
	if said := NewRemoteTools("http://a b", "").SwarmPrune(context.Background()); said["error"] == nil {
		t.Errorf("no address: %v", said)
	}
	if said := NewRemoteTools("http://127.0.0.1", "").ask(context.Background(), "POST", "/", make(chan int), ""); said["error"] == nil {
		t.Errorf("no JSON: %v", said)
	}
	late, cancel := context.WithDeadline(context.Background(), time.Now().Add(-time.Second))
	defer cancel()
	if said := NewRemoteTools("http://127.0.0.1", "").SwarmPrune(late); said["error"] != "timed out" {
		t.Errorf("too late: %v", said)
	}
}

// The first request may have to start the manager first.
func TestRemoteToolsOnFirstUse(t *testing.T) {
	manager := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write([]byte("{}")) }))
	defer manager.Close()
	tools, calls := NewRemoteTools(manager.URL, ""), 0
	tools.OnFirstUse = func(context.Context) error {
		calls++
		return errors.New("it does not start")
	}
	if said := tools.SwarmPause(context.Background()); said["error"] != "it does not start" {
		t.Errorf("the first says %v", said)
	}
	if said := tools.SwarmPause(context.Background()); len(said) != 0 || calls != 1 {
		t.Errorf("the second says %v after %d calls", said, calls)
	}
}
