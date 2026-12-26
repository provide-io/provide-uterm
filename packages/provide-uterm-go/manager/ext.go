//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"log/slog"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// Standardized DAS events for the agent lifecycle. The Python side builds these
// via provide.telemetry event(); here they are the equivalent dotted strings
// used as structured-log event names.
const (
	EventAgentSpawned = "terminal.agent.spawned"
	EventAgentExited  = "terminal.agent.exited"
	EventAgentKilled  = "terminal.agent.killed"
)

// AgentSpawnPolicyGate decides whether an agent spawn is allowed. Mirrors the
// AgentSpawnPolicyGate protocol in manager/ext.py.
type AgentSpawnPolicyGate interface {
	// InterceptSpawn returns true to allow the spawn, false to reject.
	InterceptSpawn(ctx context.Context, agentID, configPath string, rawConfig map[string]any) bool
}

// NoOpAgentSpawnPolicyGate allows all spawns (the default gate).
type NoOpAgentSpawnPolicyGate struct{}

// InterceptSpawn always allows.
func (NoOpAgentSpawnPolicyGate) InterceptSpawn(_ context.Context, _, _ string, _ map[string]any) bool {
	return true
}

// WebhookAgentSpawnPolicyGate delegates spawn decisions to an external webhook,
// mirroring WebhookAgentSpawnPolicyGate in manager/ext.py.
type WebhookAgentSpawnPolicyGate struct {
	url    string
	secret string
	client *egress.WebhookClient
	logger *slog.Logger
	now    func() float64 // the wall clock that signatures are judged by
}

// NewWebhookAgentSpawnPolicyGate constructs a webhook gate. The answer that
// allows a spawn has to come from the URL configured, at an address that guard
// allows; nil is a guard with the defaults. With a secret it has to be signed.
func NewWebhookAgentSpawnPolicyGate(url, secret string, timeoutS float64, guard *egress.Guard) *WebhookAgentSpawnPolicyGate {
	if timeoutS <= 0 {
		timeoutS = 2.0
	}
	return &WebhookAgentSpawnPolicyGate{
		url:    url,
		secret: secret,
		client: guard.WebhookClient(time.Duration(timeoutS * float64(time.Second))),
		logger: getLogger("provide.uterm.manager.ext"),
		now:    func() float64 { return float64(time.Now().UnixNano()) / 1e9 },
	}
}

// canonicalJSON serializes payload with sorted keys and no spaces, matching
// json.dumps(payload, separators=(",", ":"), sort_keys=True). Go's json.Marshal
// already emits map keys in sorted order with compact separators, so it is
// byte-identical for the string-keyed shapes used here.
func canonicalJSON(payload map[string]any) []byte {
	b, _ := json.Marshal(payload)
	return b
}

// InterceptSpawn posts the signed request to the webhook. Only a 200 whose body
// says "allow": true allows a spawn.
func (g *WebhookAgentSpawnPolicyGate) InterceptSpawn(ctx context.Context, agentID, configPath string, rawConfig map[string]any) bool {
	if rawConfig == nil {
		rawConfig = map[string]any{}
	}
	payload := map[string]any{
		"agent_id":    agentID,
		"config_path": configPath,
		"raw_config":  rawConfig,
	}
	body := canonicalJSON(payload)
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, g.url, bytes.NewReader(body))
	if err != nil {
		g.failed(err)
		return false
	}
	req.Header.Set("Content-Type", "application/json")
	if g.secret != "" {
		mac := hmac.New(sha256.New, []byte(g.secret))
		mac.Write(body)
		req.Header.Set("X-Signature", "sha256="+hex.EncodeToString(mac.Sum(nil)))
	}
	answer, err := g.client.Exchange(req)
	if err != nil {
		g.failed(err)
		return false
	}
	if answer.Status != http.StatusOK || !g.verifies(answer) {
		return false
	}
	var decoded map[string]any
	if err := boundedjson.Unmarshal(answer.Body, &decoded); err != nil {
		g.failed(err)
		return false
	}
	allow, _ := decoded["allow"].(bool)
	return allow
}

// verifies reports whether the webhook gave the answer, as far as can be told:
// with no secret it cannot.
func (g *WebhookAgentSpawnPolicyGate) verifies(answer egress.Answer) bool {
	now := g.now()
	return g.secret == "" || serverauth.VerifyWebhookSignature(g.secret, answer.Body,
		answer.Header.Get("X-Uterm-Signature"), answer.Header.Get("X-Uterm-Timestamp"), serverauth.DefaultMaxAgeS, &now)
}

func (g *WebhookAgentSpawnPolicyGate) failed(err error) {
	g.logger.Warn("spawn_policy_webhook_failed", "url", egress.DisplayURL(g.url), "error", egress.ErrorText(err))
}
