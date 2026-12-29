//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"log/slog"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// credentialURLs are URLs with a password in them that no request to succeeds:
// nothing listens at the first, and the second is refused by the HTTP client in
// words that quote it, for what follows the colon is read as a port.
var credentialURLs = []string{
	"http://user:hunter2@127.0.0.1:1/hook?key=hunter2#hunter2", // pragma: allowlist secret
	"http://127.0.0.1:hunter2/hook",
}

// assertNoCredentials requires want in what was logged, and no password.
func assertNoCredentials(t *testing.T, logs *bytes.Buffer, want ...string) {
	t.Helper()
	for _, text := range append(want, "url=") {
		if !strings.Contains(logs.String(), text) {
			t.Errorf("no %q in %s", text, logs)
		}
	}
	if strings.Contains(logs.String(), "hunter2") {
		t.Errorf("a password is logged: %s", logs)
	}
}

func bufferLogger() (*slog.Logger, *bytes.Buffer) {
	var logs bytes.Buffer
	return slog.New(slog.NewTextHandler(&logs, nil)), &logs
}

func TestAWebhookThatFailsIsLoggedWithoutItsCredentials(t *testing.T) {
	for _, target := range credentialURLs {
		logger, logs := bufferLogger()
		m := NewWebhookRegistry(WebhookOptions{RetryDelays: []time.Duration{}, Logger: logger, HasLiveTunnelShare: func(string) bool { return true }})
		entry := &webhookEntry{id: "w1", sessionID: "s1", url: target}
		m.post(entry, loopbackAddress, map[string]any{"type": "output"})
		assertNoCredentials(t, logs, "webhook_delivery_error", "webhook_delivery_giving_up")
		m.post(entry, loopbackAddress, map[string]any{"type": make(chan int)})
		for range webhookMaxBlockedDeliveries {
			m.recordGuardBlock(entry, &EgressBlockedError{Msg: "refused"})
		}
		assertNoCredentials(t, logs, "webhook_delivery_blocked", "webhook_auto_unregistered")
	}

	logger, logs := bufferLogger()
	m := NewWebhookRegistry(WebhookOptions{
		AllowLoopbackDestinations: true, Logger: logger, HasLiveTunnelShare: func(string) bool { return true },
	})
	m.deliver(&webhookEntry{id: "w1", sessionID: "s1", url: credentialURLs[0]}, nil)
	assertNoCredentials(t, logs, "loopback_destination_with_live_tunnel_share")

	logger, logs = bufferLogger()
	m = NewWebhookRegistry(WebhookOptions{Logger: logger})
	m.client = &http.Client{Transport: fixedStatusRoundTripper{status: http.StatusBadGateway}}
	m.attempt(&webhookEntry{id: "w1", sessionID: "s1", url: credentialURLs[0]}, egress.Route{}, nil, http.Header{}, 0)
	assertNoCredentials(t, logs, "webhook_delivery_failed")
}

func TestARelayThatFailsIsLoggedWithoutItsCredentials(t *testing.T) {
	for _, target := range append(credentialURLs, "http://user:hunter2@169.254.169.254") { // pragma: allowlist secret
		logger, logs := bufferLogger()
		pi := NewPamIntegration(serverconfig.PamConfig{RelayURL: &target, RelayToken: strptr("t")}, newFakeRegistry(), nil, nil, logger)
		pi.forwardToRelay(context.Background(), map[string]any{"event": "open"})
		pi.forwardToRelay(context.Background(), map[string]any{"event": make(chan int)})
		assertNoCredentials(t, logs, "pam_relay_forward_")
		if _, _, err := pi.createRelayTunnel(context.Background(), "s", "d"); err == nil {
			t.Errorf("%s made a tunnel", target)
		}
		assertNoCredentials(t, logs, "create_relay_tunnel_failed")
	}
}

// firstLine is a log that passes on the first line written to it.
type firstLine chan string

func (l firstLine) Write(line []byte) (int, error) {
	select {
	case l <- string(line):
	default:
	}
	return len(line), nil
}

func TestAHeartbeatThatFailsIsLoggedWithoutItsCredentials(t *testing.T) {
	for _, target := range append(credentialURLs, "http://user:hunter2@169.254.169.254") { // pragma: allowlist secret
		logs := make(firstLine, 1)
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			cfg.Governance.DiscoveryProvider = "webhook"
			cfg.Governance.RegistryWebhookURL = &target
			cfg.Governance.RegistryWebhookIntervalS = 0.005
			deps.Logger = slog.New(slog.NewTextHandler(logs, &slog.HandlerOptions{Level: slog.LevelWarn}))
		})
		ctx, cancel := context.WithCancel(context.Background())
		ts.srv.startNodeRegistryHeartbeat(ctx)
		line := <-logs
		cancel()
		ts.srv.sweepWG.Wait()
		if !strings.Contains(line, "node_registry_heartbeat_failed") || strings.Contains(line, "hunter2") {
			t.Errorf("%s: %s", target, line)
		}
	}
}
