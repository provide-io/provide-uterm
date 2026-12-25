//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/tls"
	"encoding/base64"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strconv"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/manager"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// unnamed are what operatorWebhooks calls and the corpus does not name: the relay
// of the PAM integration, the key set of the identity provider, and the policy
// that the manager asks before it spawns an agent.
var unnamed = []string{"pam_relay", "pam_tunnel", "key_set", "spawn_policy"}

// operatorWebhooks calls each webhook the corpus names that this port has, and
// the unnamed.
var operatorWebhooks = map[string]func(url string, guard *EgressGuard){
	"authorization": func(url string, guard *EgressGuard) {
		serverauth.NewWebhookAuthorizationProvider(url, "", 2, guard.Guard).IsAdmin(serverauth.AnonymousPrincipal())
	},
	"identity_provider": func(url string, guard *EgressGuard) {
		idp, _ := serverauth.NewWebhookIdentityProvider(url, serverauth.WebhookIDPOptions{Guard: guard.Guard})
		_, _ = idp.Authenticate(context.Background(), &serverauth.Request{})
	},
	"discovery": func(url string, guard *EgressGuard) {
		_ = NewWebhookDiscoveryProvider(url, "", 2, guard).Announce(context.Background(), NodeStatus{})
	},
	"recording": func(url string, guard *EgressGuard) {
		_ = NewWebhookRecordingStore(url, "", 2*time.Second, guard).EndSession("s1")
	},
	"input_policy": func(url string, guard *EgressGuard) {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.PolicyWebhookURL = &url
		_, _ = NewPolicyWebhook(cfg, guard.Guard, nil).InterceptInput(context.Background(), "ls", hub.PolicyContext{})
	},
	"fanout_policy": func(url string, guard *EgressGuard) {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.PolicyWebhookURL = &url
		NewPolicyWebhook(cfg, guard.Guard, nil).InterceptFanout(context.Background(), "ls", hub.PolicyContext{}, "g")
	},
	"behavioral_audit": func(url string, guard *EgressGuard) {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.BehavioralAuditURL = &url
		_, _ = NewBehavioralAuditWebhook(cfg, guard.Guard, nil).AuditConnection(
			context.Background(), hub.ConnectionHeuristics{}, hub.PolicyContext{}, hub.BehavioralThresholds{})
	},
	"telemetry": func(url string, guard *EgressGuard) {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Governance.TelemetryWebhookURL = &url
		_ = NewTelemetryWebhook(cfg, guard.Guard, nil, quietLogger()).Emit(context.Background(), hub.TelemetryEvent{})
	},
	"pam_owner": func(url string, guard *EgressGuard) {
		pi := NewPamIntegration(ownerHookAt(url), newFakeRegistry(), guard, quietLogger())
		_, _ = pi.askOwner(context.Background(), pty.PamEvent{Username: "ada"}, "s1", false)
	},
	"pam_relay": func(url string, guard *EgressGuard) {
		token := "relay-token"
		cfg := serverconfig.PamConfig{RelayURL: &url, RelayToken: &token}
		NewPamIntegration(cfg, newFakeRegistry(), guard, quietLogger()).
			forwardToRelay(context.Background(), map[string]any{"event": "open"})
	},
	"pam_tunnel": func(url string, guard *EgressGuard) {
		token := "relay-token"
		cfg := serverconfig.PamConfig{RelayURL: &url, RelayToken: &token}
		NewPamIntegration(cfg, newFakeRegistry(), guard, quietLogger()).
			provisionTunnel(context.Background(), pty.PamEvent{Username: "ada"}, "s1")
	},
	"key_set": func(url string, guard *EgressGuard) {
		cfg := &serverconfig.AuthConfig{Mode: "jwt", JWTJWKSURL: &url, JWTAlgorithms: []string{"RS256"}}
		part := base64.RawURLEncoding.EncodeToString
		token := part([]byte(`{"alg":"RS256","kid":"k"}`)) + "." + part([]byte(`{}`)) + "." + part([]byte("signature"))
		_, _ = serverauth.NewLocalIdentityProvider(cfg, nil, guard.Guard).PrincipalFromJWTToken(token)
	},
	"spawn_policy": func(url string, guard *EgressGuard) {
		manager.NewWebhookAgentSpawnPolicyGate(url, "", 2, guard.Guard).InterceptSpawn(context.Background(), "a", "c", nil)
	},
}

// TestOperatorWebhookCorpus replays security_connectors_golden.json: whichever
// webhook an operator configures, the request goes to the addresses that were
// checked and to no other, under the name in the URL, and follows no redirect.
func TestOperatorWebhookCorpus(t *testing.T) {
	var rows []struct {
		Name        string
		URL         string
		Kinds       []string
		Resolved    []string
		Unreachable []string
		Dials       []webhookDial
	}
	securityConnectorsCorpus(t, "operator_webhooks", &rows)
	certificate, pool := hookCertificate(t)
	for _, row := range rows {
		for kind, call := range operatorWebhooks {
			if !slices.Contains(append(row.Kinds, unnamed...), kind) {
				t.Fatalf("the corpus has no webhook %q", kind)
			}
			var requests []http.Request
			endpoint := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				requests = append(requests, *r)
				http.Redirect(w, r, "https://elsewhere.example/", http.StatusTemporaryRedirect)
			}))
			endpoint.TLS = &tls.Config{Certificates: []tls.Certificate{certificate}, MinVersion: tls.VersionTLS12}
			endpoint.StartTLS()

			var dials []webhookDial
			guard := NewEgressGuard(fixedResolver(row.Resolved...), nil)
			guard.TLS = &tls.Config{RootCAs: pool, MinVersion: tls.VersionTLS12}
			guard.Dial = func(ctx context.Context, network, hostPort string) (net.Conn, error) {
				address, port, _ := net.SplitHostPort(hostPort)
				number, _ := strconv.Atoi(port)
				dials = append(dials, webhookDial{Address: address, Port: number})
				if slices.Contains(row.Unreachable, address) {
					return nil, errors.New("refused")
				}
				return (&net.Dialer{}).DialContext(ctx, network, endpoint.Listener.Addr().String())
			}
			call(row.URL, guard)
			endpoint.Close()

			if len(requests) != min(len(row.Dials), 1) {
				t.Errorf("%s, %s: %d requests", row.Name, kind, len(requests))
				continue
			}
			for i := range dials {
				dials[i].HostHeader, dials[i].ServerName = requests[0].Host, &requests[0].TLS.ServerName
			}
			if len(dials) != len(row.Dials) || (len(dials) > 0 && !reflect.DeepEqual(dials, row.Dials)) {
				t.Errorf("%s, %s: dialled %+v, want %+v", row.Name, kind, dials, row.Dials)
			}
		}
	}
}

// A webhook whose URL cannot be requested is refused like any other.
func TestOperatorWebhookURLThatDoesNotParse(t *testing.T) {
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
		t.Error("something was resolved")
		return nil, errors.New("no")
	}, nil)
	for _, call := range operatorWebhooks {
		call("http://ops.example/\x7f", guard)
	}
	meta, err := NewWebhookRecordingStore("http://ops.example/\x7f", "", time.Second, guard).RecordingMeta("s1")
	if err != nil || meta.Exists {
		t.Errorf("%+v %v", meta, err)
	}
}
