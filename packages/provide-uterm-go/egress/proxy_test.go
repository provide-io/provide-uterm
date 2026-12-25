//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
	"time"
)

// TestProxyURLCorpus replays the rows of configschema_golden.json that set
// security.egress_proxy_url.
func TestProxyURLCorpus(t *testing.T) {
	var rows []struct {
		Model    string
		Name     string
		Kwargs   map[string]any
		Accepted map[string]any
		Errors   []struct{ Msg string }
	}
	corpus(t, "configschema", "cases", &rows)
	replayed := 0
	for _, row := range rows {
		value, isText := row.Kwargs["egress_proxy_url"].(string)
		if row.Model != "SecurityConfig" || !isText {
			continue
		}
		replayed++
		parsed, err := ParseProxyURL(ProxyURL(value))
		if len(row.Errors) > 0 {
			if want := strings.TrimPrefix(row.Errors[0].Msg, "Value error, "); err == nil || err.Error() != want {
				t.Errorf("%s: %v, want %q", row.Name, err, want)
			}
			continue
		}
		if err != nil || parsed.String() != value {
			t.Errorf("%s: %v %v", row.Name, parsed, err)
		}
		shown, _ := row.Accepted["egress_proxy_url"].(string)
		asJSON, _ := json.Marshal(ProxyURL(value))
		for want, got := range map[string]string{
			shown:                       ProxyURL(value).String(),
			fmt.Sprintf("%#v", shown):   fmt.Sprintf("%#v", ProxyURL(value)),
			`"` + shown + `"`:           string(asJSON),
			"[INFO] " + shown + " text": "[INFO] " + ProxyURL(value).LogValue().String() + " text",
		} {
			if got != want {
				t.Errorf("%s: shown as %s, want %s", row.Name, got, want)
			}
		}
	}
	if replayed == 0 {
		t.Fatal("no rows")
	}
}

// The ports at the edges are ports.
func TestProxyURLPorts(t *testing.T) {
	for value, usable := range map[ProxyURL]bool{
		"http://proxy.example:1": true, "http://proxy.example:65535": true, "http://proxy.example:": false,
	} {
		if _, err := ParseProxyURL(value); (err == nil) != usable {
			t.Errorf("%s: %v", value, err)
		}
	}
}

// TestOperatorRoutesThroughAProxy replays the operator's rows of
// security_connectors_golden.json § egress_proxy that have a proxy.
func TestOperatorRoutesThroughAProxy(t *testing.T) {
	var rows struct {
		Cases []struct {
			Kind      string
			Target    string
			Proxy     *string
			Outcome   string
			Addresses []string
			Request   string
			Authority string
		}
	}
	corpus(t, "security_connectors", "egress_proxy", &rows)
	for _, row := range rows.Cases {
		if row.Kind != "operator" || row.Proxy == nil {
			continue
		}
		var request, authority string
		proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			request, authority = "absolute-form", r.Host
			if r.Method == http.MethodConnect {
				request = r.Method
			}
			w.WriteHeader(http.StatusBadGateway)
		}))
		var dials []string
		guard := NewGuard(answering("10.9.9.9"), nil)
		guard.Proxy, _ = ParseProxyURL(ProxyURL(*row.Proxy))
		guard.Dial = func(ctx context.Context, network, address string) (net.Conn, error) {
			host, _, _ := net.SplitHostPort(address)
			dials = append(dials, host)
			if host != "10.9.9.9" {
				return nil, errors.New("refused")
			}
			return (&net.Dialer{}).DialContext(ctx, network, proxy.Listener.Addr().String())
		}
		resp, err := guard.WebhookClient(time.Second).Do(get(context.Background(), t, row.Target))
		if err == nil {
			_ = resp.Body.Close()
		}
		proxy.Close()
		want := row.Addresses
		if row.Outcome == "proxy" {
			want = []string{"10.9.9.9"}
		}
		if isBlocked(err) != (row.Outcome == "refused") || !slices.Equal(dials, want) ||
			request != row.Request || authority != row.Authority {
			t.Errorf("%s: dialled %v for %q %q: %v", row.Target, dials, request, authority, err)
		}
	}
}

// Numbers and names that only look alike are told apart, and only the metadata
// host's own name is refused by name.
func TestAddressesInHost(t *testing.T) {
	for host, want := range map[string]string{
		"127.1": "error", "127.0.0.1.": "127.0.0.1", "1": "error", "0x": "error", "a.0x7f": "error",
		"0xg": "", "a1": "", "a.1b": "", "": "error", "a..b": "error", "a%2eb": "error", "ünï.example": "error",
		"metadata.google.internal.": "error", "x.metadata.google.internal": "", "localhost.example": "",
		"notlocalhost": "", "LOCALHOST.": "127.0.0.1 ::1", "a.localhost": "127.0.0.1 ::1",
	} {
		addresses, err := addressesInHost(host)
		texts := make([]string, 0, 2)
		for _, ip := range addresses {
			texts = append(texts, ip.String())
		}
		got := strings.Join(texts, " ")
		if err != nil {
			got = "error"
		}
		if got != want {
			t.Errorf("%q: %q, want %q", host, got, want)
		}
	}
}

// A proxy without a usable address is an endpoint that cannot be reached.
func TestProxyWithoutAUsableAddress(t *testing.T) {
	for _, answer := range [][]string{nil, {"10.9.9.9", "169.254.169.254"}, {"10.9.9.9", "nonsense"}} {
		guard := NewGuard(answering(answer...), nil)
		guard.Proxy, _ = ParseProxyURL("http://proxy.example.:3128")
		guard.Dial = func(_ context.Context, _, address string) (net.Conn, error) {
			t.Errorf("%v: dialled %s", answer, address)
			return nil, errors.New("refused")
		}
		_, err := guard.WebhookClient(time.Second).Do(get(context.Background(), t, "https://hook.example/in"))
		if err == nil || isBlocked(err) || !strings.Contains(err.Error(), "no address to dial") {
			t.Errorf("%v: %v", answer, err)
		}
	}
}
