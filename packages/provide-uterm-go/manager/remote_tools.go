//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// remoteToolTimeout is how long a manager may take to answer a tool.
const remoteToolTimeout = 20 * time.Second

// RemoteTools are the tools of ManagerTools for a manager that is another process, over
// its HTTP routes: the branch of the reference's tools that has a base_url. An answer has
// an "error" where the manager gave none.
type RemoteTools struct {
	// AgentTelemetryFields are per-agent field names that SwarmStatus leaves out unless
	// it is asked for telemetry (nil = none).
	AgentTelemetryFields map[string]struct{}
	// OnFirstUse is called once before the first request, to start the manager for
	// example. An error of it is the answer to that request.
	OnFirstUse func(ctx context.Context) error

	baseURL string
	token   string
	client  *egress.WebhookClient
	first   sync.Once
}

// NewRemoteTools returns the tools for the manager at baseURL. token is its operator
// token, or empty if it wants none.
func NewRemoteTools(baseURL, token string) *RemoteTools {
	return &RemoteTools{baseURL: baseURL, token: token, client: egress.NewGuard(nil, nil).WebhookClient(remoteToolTimeout)}
}

// agentPath is the path of an agent. Its id is one part of it, whatever is in it.
func agentPath(agentID, action string) string {
	return "/agent/" + strings.ReplaceAll(url.QueryEscape(agentID), "+", "%20") + action
}

// ask sends one request and returns the manager's answer, or an error: the manager's own,
// or failure where it gave none.
func (t *RemoteTools) ask(ctx context.Context, method, path string, body any, failure string) map[string]any {
	answer, err := t.exchange(ctx, method, path, body)
	if err != nil {
		return map[string]any{"error": errorWithoutURL(err)}
	}
	if answer.Status >= 300 && answer.Status < 400 {
		// Not followed, and not where it leads: that is not the manager's to choose.
		return map[string]any{"error": fmt.Sprintf("redirect refused: HTTP %d", answer.Status)}
	}
	var said any
	if !boundedjson.Within(answer.Body, boundedjson.MaxDepth) {
		return map[string]any{"error": "the answer nests too deeply"}
	}
	if err := json.Unmarshal(answer.Body, &said); err != nil {
		return map[string]any{"error": err.Error()}
	}
	data, isObject := said.(map[string]any)
	succeeded := answer.Status >= 200 && answer.Status < 300
	switch {
	case succeeded && isObject:
		return data
	case succeeded:
		return map[string]any{"value": said}
	case !isObject:
		return map[string]any{"error": fmt.Sprint(said)}
	case data["error"] == nil:
		return map[string]any{"error": failure}
	}
	return map[string]any{"error": data["error"]}
}

func (t *RemoteTools) exchange(ctx context.Context, method, path string, body any) (egress.Answer, error) {
	var err error
	t.first.Do(func() {
		if t.OnFirstUse != nil {
			err = t.OnFirstUse(ctx)
		}
	})
	if err != nil {
		return egress.Answer{}, err
	}
	var content []byte
	if body != nil {
		if content, err = json.Marshal(body); err != nil {
			return egress.Answer{}, err
		}
	}
	req, err := http.NewRequestWithContext(ctx, method, t.baseURL+path, bytes.NewReader(content))
	if err != nil {
		return egress.Answer{}, err
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if t.token != "" {
		req.Header.Set("Authorization", "Bearer "+t.token)
	}
	return t.client.Exchange(req)
}

// errorWithoutURL is what an error says, without the URL that one of the HTTP client
// quotes.
func errorWithoutURL(err error) string {
	if errors.Is(err, context.DeadlineExceeded) {
		return "timed out"
	}
	var quoting *url.Error
	if errors.As(err, &quoting) {
		return quoting.Err.Error()
	}
	return err.Error()
}

// SwarmStatus returns the current swarm status, optionally stripping per-agent telemetry
// fields.
func (t *RemoteTools) SwarmStatus(ctx context.Context, includeTelemetry bool) map[string]any {
	data := t.ask(ctx, http.MethodGet, "/swarm/status", nil, "Failed to get swarm status")
	if !includeTelemetry && len(t.AgentTelemetryFields) > 0 {
		stripAgentsTelemetry(data, t.AgentTelemetryFields)
	}
	return data
}

// SwarmSpawnBatch starts a staggered batch spawn. The manager knows its own directory of
// configurations, and judges the paths.
func (t *RemoteTools) SwarmSpawnBatch(ctx context.Context, configPaths []string, groupSize int, groupDelay float64, nameStyle, nameBase string) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/spawn-batch", SpawnBatchRequest{
		ConfigPaths: configPaths, GroupSize: groupSize, GroupDelay: groupDelay, NameStyle: nameStyle, NameBase: nameBase,
	}, "Failed to spawn batch")
}

// SwarmPause pauses the swarm.
func (t *RemoteTools) SwarmPause(ctx context.Context) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/pause", nil, "Failed to pause swarm")
}

// SwarmResume resumes the swarm.
func (t *RemoteTools) SwarmResume(ctx context.Context) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/resume", nil, "Failed to resume swarm")
}

// SwarmKillAll kills all agents.
func (t *RemoteTools) SwarmKillAll(ctx context.Context) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/kill-all", nil, "Failed to kill all")
}

// SwarmClear clears the swarm.
func (t *RemoteTools) SwarmClear(ctx context.Context) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/clear", nil, "Failed to clear swarm")
}

// SwarmPrune prunes terminal agents.
func (t *RemoteTools) SwarmPrune(ctx context.Context) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/prune", nil, "Failed to prune")
}

// SwarmSetDesired sets the desired agent count.
func (t *RemoteTools) SwarmSetDesired(ctx context.Context, count int) map[string]any {
	return t.ask(ctx, http.MethodPost, "/swarm/desired", map[string]any{"count": count}, "Failed to set desired")
}

// AgentList lists agents, optionally filtered by state.
func (t *RemoteTools) AgentList(ctx context.Context, state string) map[string]any {
	path := "/agents"
	if state != "" {
		path += "?" + url.Values{"state": {state}}.Encode()
	}
	return t.ask(ctx, http.MethodGet, path, nil, "Failed to list agents")
}

// AgentStatus returns one agent's status.
func (t *RemoteTools) AgentStatus(ctx context.Context, agentID string) map[string]any {
	return t.ask(ctx, http.MethodGet, agentPath(agentID, "/status"), nil, "Agent "+agentID+" not found")
}

// AgentKill terminates an agent process and removes it.
func (t *RemoteTools) AgentKill(ctx context.Context, agentID string) map[string]any {
	return t.ask(ctx, http.MethodDelete, agentPath(agentID, ""), nil, "Failed to kill "+agentID)
}

// AgentPause pauses a single agent.
func (t *RemoteTools) AgentPause(ctx context.Context, agentID string) map[string]any {
	return t.ask(ctx, http.MethodPost, agentPath(agentID, "/pause"), nil, "Failed to pause "+agentID)
}

// AgentResume resumes a single agent.
func (t *RemoteTools) AgentResume(ctx context.Context, agentID string) map[string]any {
	return t.ask(ctx, http.MethodPost, agentPath(agentID, "/resume"), nil, "Failed to resume "+agentID)
}

// AgentRestart queues a restart command for an agent.
func (t *RemoteTools) AgentRestart(ctx context.Context, agentID string) map[string]any {
	return t.ask(ctx, http.MethodPost, agentPath(agentID, "/restart"), nil, "Failed to restart "+agentID)
}

// AgentEvents returns recent events for an agent.
func (t *RemoteTools) AgentEvents(ctx context.Context, agentID string) map[string]any {
	return t.ask(ctx, http.MethodGet, agentPath(agentID, "/events"), nil, "Failed to get events for "+agentID)
}
