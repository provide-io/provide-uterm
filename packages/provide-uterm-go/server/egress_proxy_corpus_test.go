//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// TestEgressProxyCorpus replays security_connectors_golden.json: with a proxy
// configured, every webhook request goes to the proxy under the name in its URL,
// but an address written in the URL is judged here all the same, and a loopback
// target that is permitted is dialled directly.
func TestEgressProxyCorpus(t *testing.T) {
	var corpus struct {
		Resolver map[string][]string
		Cases    []struct {
			Kind      string
			Target    string
			Proxy     *string
			Permitted bool `json:"loopback_permitted"`
			Outcome   string
			Addresses []string
			Request   string
			Authority string
		}
	}
	securityConnectorsCorpus(t, "egress_proxy", &corpus)
	if len(corpus.Cases) == 0 {
		t.Fatal("no cases")
	}
	resolver := func(_ context.Context, host string) ([]string, error) {
		if addresses, ok := corpus.Resolver[host]; ok {
			return addresses, nil
		}
		return nil, errors.New("no such host")
	}
	for _, row := range corpus.Cases {
		calls := operatorWebhooks
		if row.Kind == "session" {
			calls = map[string]func(string, *EgressGuard){"session": func(target string, guard *EgressGuard) {
				m := NewWebhookRegistry(WebhookOptions{
					Guard: guard, AllowLoopbackDestinations: row.Permitted, RetryDelays: []time.Duration{},
				})
				// Each row checks one attempt. Check the override before a
				// failed request can trigger all three default retries.
				if len(m.retryDelays) != 0 {
					t.Fatalf("expected one attempt, got retries %v", m.retryDelays)
				}
				if err := m.ValidateURL(target); (err != nil) != (row.Outcome == "refused") {
					t.Errorf("%s, permitted=%v: registration answers %v", target, row.Permitted, err)
				}
				m.deliver(&webhookEntry{id: "w1", sessionID: "s1", url: target}, map[string]any{"type": "output"})
			}}
		}
		for kind, call := range calls {
			var request, authority string
			proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				request, authority = "absolute-form", r.Host
				if r.Method == http.MethodConnect {
					request = http.MethodConnect
				} else if r.URL.Host != r.Host {
					t.Errorf("%s asked for %s of %s", kind, r.URL, r.Host)
				}
				w.WriteHeader(http.StatusBadGateway)
			}))
			guard := NewEgressGuard(resolver, nil)
			if row.Proxy != nil {
				parsed, err := egress.ParseProxyURL(egress.ProxyURL(*row.Proxy))
				if err != nil {
					t.Fatal(err)
				}
				guard.Proxy = parsed
			}
			var dials []string
			guard.Dial = func(ctx context.Context, network, address string) (net.Conn, error) {
				dials = append(dials, address)
				if row.Outcome == "proxy" {
					return (&net.Dialer{}).DialContext(ctx, network, proxy.Listener.Addr().String())
				}
				return nil, errors.New("refused")
			}
			call(row.Target, guard)
			proxy.Close()

			var want []string
			switch row.Outcome {
			case "proxy":
				want = []string{"10.9.9.9:3128"}
			case "direct":
				target, _ := url.Parse(row.Target)
				port := target.Port()
				if port == "" {
					port = map[string]string{"http": "80", "https": "443"}[target.Scheme]
				}
				for _, address := range row.Addresses {
					want = append(want, net.JoinHostPort(egress.ParseIP(address).String(), port))
				}
			}
			if !slices.Equal(dials, want) || request != row.Request || authority != row.Authority {
				t.Errorf("%s, %s, proxy=%v, permitted=%v: dialled %v for %q %q, want %v for %q %q", kind, row.Target,
					row.Proxy != nil, row.Permitted, dials, request, authority, want, row.Request, row.Authority)
			}
		}
	}
}

// proxied delivers one event to an https webhook through a proxy with
// credentials, and returns what was logged.
func proxied(t *testing.T, resolver EgressResolver, dial egress.DialFunc) string {
	t.Helper()
	proxy, err := egress.ParseProxyURL("http://ops:hunter2@proxy.example:3128") // pragma: allowlist secret
	if err != nil {
		t.Fatal(err)
	}
	guard := NewEgressGuard(resolver, nil)
	guard.Proxy, guard.Dial = proxy, dial
	var logs bytes.Buffer
	m := NewWebhookRegistry(WebhookOptions{
		Guard: guard, RetryDelays: []time.Duration{}, Logger: slog.New(slog.NewJSONHandler(&logs, nil)),
	})
	m.deliver(&webhookEntry{id: "w1", sessionID: "s1", url: "https://hook.example/in"}, map[string]any{"type": "output"})
	return logs.String()
}

// The proxy is told who asks, and nobody else is.
func TestEgressProxyCredentials(t *testing.T) {
	var authorization string
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		authorization = r.Header.Get("Proxy-Authorization")
		w.WriteHeader(http.StatusProxyAuthRequired)
	}))
	defer proxy.Close()
	logs := proxied(t, fixedResolver("10.9.9.9"), func(ctx context.Context, network, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, network, proxy.Listener.Addr().String())
	})
	want := &http.Request{Header: http.Header{}}
	want.SetBasicAuth("ops", "hunter2")
	if authorization != want.Header.Get("Authorization") {
		t.Errorf("Proxy-Authorization = %q", authorization)
	}
	if !strings.Contains(logs, "webhook_delivery_giving_up") || strings.Contains(logs, "hunter2") {
		t.Errorf("logs: %s", logs)
	}
}

// A proxy that cannot be reached fails the delivery. There is no way around it,
// and a proxy whose name turns out to mean cloud metadata is not one.
func TestEgressProxyIsNeverBypassed(t *testing.T) {
	for name, c := range map[string]struct {
		resolver EgressResolver
		want     []string
	}{
		"refuses":           {fixedResolver("10.9.9.9"), []string{"10.9.9.9:3128"}},
		"unresolved":        {fixedResolver(), nil},
		"cloud metadata":    {fixedResolver("10.9.9.9", "169.254.169.254"), nil},
		"not an address":    {fixedResolver("10.9.9.9", "nonsense"), nil},
		"has two addresses": {fixedResolver("10.9.9.9", "10.9.9.10"), []string{"10.9.9.9:3128", "10.9.9.10:3128"}},
	} {
		var dials []string
		logs := proxied(t, c.resolver, func(_ context.Context, _, address string) (net.Conn, error) {
			dials = append(dials, address)
			return nil, errors.New("refused")
		})
		if !slices.Equal(dials, c.want) {
			t.Errorf("%s: dialled %v, want %v", name, dials, c.want)
		}
		if !strings.Contains(logs, "webhook_delivery_giving_up") || strings.Contains(logs, "hunter2") {
			t.Errorf("%s: logs: %s", name, logs)
		}
	}
}

// §4 holds with a proxy too: a permitted loopback target is dialled from here.
func TestEgressProxyLeavesTheTunnelShareRule(t *testing.T) {
	guard := NewEgressGuard(fixedResolver("10.9.9.9"), nil)
	guard.Proxy, _ = egress.ParseProxyURL("http://proxy.example:3128")
	c := newCounters()
	m := NewWebhookRegistry(WebhookOptions{
		Guard: guard, AllowLoopbackDestinations: true, RetryDelays: []time.Duration{}, OnMetric: c.inc,
		HasLiveTunnelShare: func(string) bool { return true },
	})
	m.deliver(&webhookEntry{id: "w1", sessionID: "s1", url: "http://localhost:9000/in"}, map[string]any{"type": "output"})
	if c.get("webhook_delivery_blocked_tunnel_total") != 1 {
		t.Error("a shared session reached loopback")
	}
}
