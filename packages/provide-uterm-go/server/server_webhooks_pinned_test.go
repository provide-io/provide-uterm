//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// A destination that redirects sends the delivery nowhere: only the registered
// address was checked.
func TestWebhookDeliveryNeverFollowsARedirect(t *testing.T) {
	for _, status := range []int{http.StatusFound, http.StatusTemporaryRedirect, http.StatusPermanentRedirect} {
		var reached atomic.Bool
		internal := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { reached.Store(true) }))
		hook := httptest.NewServer(http.RedirectHandler(internal.URL, status))
		c := newCounters()
		m := NewWebhookRegistry(WebhookOptions{
			AllowLoopbackDestinations: true, OnMetric: c.inc, RetryDelays: []time.Duration{},
		})
		m.deliver(&webhookEntry{id: "w1", sessionID: "s1", url: hook.URL}, map[string]any{"type": "output"})
		if reached.Load() {
			t.Errorf("%d: the redirect was followed", status)
		}
		if c.get("webhook_delivery_failed_total") != 1 {
			t.Errorf("%d: the redirect was taken for a delivery", status)
		}
		hook.Close()
		internal.Close()
	}
}

// hookCertificate is good for the names of the corpora and for the literal address of the
// corpus, and for nothing else.
func hookCertificate(t *testing.T) (tls.Certificate, *x509.CertPool) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{
		SerialNumber: big.NewInt(1), NotAfter: time.Now().Add(time.Hour), IsCA: true, BasicConstraintsValid: true,
		DNSNames: []string{"hook.example", "ops.example"}, IPAddresses: []net.IP{net.ParseIP("93.184.216.34")},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	leaf, err := x509.ParseCertificate(der)
	if err != nil {
		t.Fatal(err)
	}
	pool := x509.NewCertPool()
	pool.AddCert(leaf)
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}, pool
}

type webhookDial struct {
	Address    string
	Port       int
	HostHeader string  `json:"host_header"`
	ServerName *string `json:"server_name"`
}

// TestWebhookDeliveryCorpus replays security_connectors_golden.json: a delivery
// connects to the addresses that were checked and to no other, while the
// request and the certificate check stay those of the registered URL.
func TestWebhookDeliveryCorpus(t *testing.T) {
	var rows []struct {
		Name        string
		URL         string
		Resolved    []string
		Unreachable []string
		Dials       []webhookDial
	}
	securityConnectorsCorpus(t, "webhook_delivery", &rows)
	certificate, pool := hookCertificate(t)
	for _, row := range rows {
		var mu sync.Mutex
		var host string
		var serverName *string
		delivered := 0
		server := httptest.NewUnstartedServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
			mu.Lock()
			defer mu.Unlock()
			delivered++
			host = r.Host
			if r.TLS != nil {
				serverName = &r.TLS.ServerName
			}
		}))
		if target, _ := http.NewRequest(http.MethodPost, row.URL, http.NoBody); target.URL.Scheme == "https" {
			server.TLS = &tls.Config{Certificates: []tls.Certificate{certificate}, MinVersion: tls.VersionTLS12}
			server.StartTLS()
		} else {
			server.Start()
		}

		var dials []webhookDial
		guard := NewEgressGuard(fixedResolver(row.Resolved...), nil)
		if row.Resolved == nil { // the resolver never answers
			guard = NewEgressGuard(func(context.Context, string) ([]string, error) { select {} }, nil)
			guard.ResolveTimeout = 10 * time.Millisecond
		}
		guard.TLS = &tls.Config{RootCAs: pool, MinVersion: tls.VersionTLS12}
		guard.Dial = func(ctx context.Context, network, hostPort string) (net.Conn, error) {
			address, port, _ := net.SplitHostPort(hostPort)
			number, _ := strconv.Atoi(port)
			dials = append(dials, webhookDial{Address: address, Port: number})
			if slices.Contains(row.Unreachable, address) {
				return nil, errors.New("refused")
			}
			return (&net.Dialer{}).DialContext(ctx, network, server.Listener.Addr().String())
		}
		m := NewWebhookRegistry(WebhookOptions{Guard: guard, RetryDelays: []time.Duration{}})
		m.deliver(&webhookEntry{id: "w1", sessionID: "s1", url: row.URL}, map[string]any{"type": "output"})
		server.Close()

		if want := min(len(row.Dials), 1); delivered != want {
			t.Errorf("%s: delivered %d times, want %d", row.Name, delivered, want)
		}
		for i := range dials {
			dials[i].HostHeader, dials[i].ServerName = host, serverName
		}
		for i := range row.Dials {
			// TLS never names an address on the wire (RFC 6066); that the
			// certificate was checked against it is what the delivery shows.
			if name := row.Dials[i].ServerName; name != nil && net.ParseIP(*name) != nil {
				row.Dials[i].ServerName = new(string)
			}
		}
		if len(dials) != len(row.Dials) || (len(dials) > 0 && !reflect.DeepEqual(dials, row.Dials)) {
			t.Errorf("%s: dialled %+v, want %+v", row.Name, dials, row.Dials)
		}
	}
}

// The name of the local host is answered without asking anybody.
func TestWebhookLocalhostIsPinnedToLoopback(t *testing.T) {
	guard := NewEgressGuard(fixedResolver("93.184.216.34"), nil)
	route, loopback, err := guard.CheckWebhookDestination(context.Background(), "http://api.localhost/x", true)
	if err != nil || !loopback || !slices.Equal(route.Addresses, []string{"127.0.0.1", "::1"}) {
		t.Errorf("%v %v %v", route, loopback, err)
	}
}

// TestWebhookDNSTimeoutCorpus: the caller who registers a webhook waits for its
// name no longer than recorded, and a delivery no longer than its own limit.
func TestWebhookDNSTimeoutCorpus(t *testing.T) {
	var recorded map[string]float64
	securityConnectorsCorpus(t, "webhook_dns_timeouts", &recorded)
	var allowed time.Duration
	m := NewWebhookRegistry(WebhookOptions{RetryDelays: []time.Duration{}, Guard: NewEgressGuard(
		func(ctx context.Context, _ string) ([]string, error) {
			deadline, _ := ctx.Deadline()
			allowed = time.Until(deadline)
			return nil, errors.New("not today")
		}, nil)})
	if _, err := m.Register("s1", "https://hook.example/in", nil, "", "", nil); err == nil {
		t.Error("a name nobody resolved was registered")
	}
	assertAbout(t, "registration", allowed, recorded["registration_s"])
	m.deliver(&webhookEntry{id: "w1", url: "https://hook.example/in"}, map[string]any{"type": "output"})
	assertAbout(t, "delivery", allowed, recorded["delivery_s"])
}

func assertAbout(t *testing.T, what string, got time.Duration, wantS float64) {
	t.Helper()
	if want := time.Duration(wantS * float64(time.Second)); got > want || got < want-time.Second/2 {
		t.Errorf("%s: a lookup may take %v, want %v", what, got, want)
	}
}

// TestLiveTunnelShare pins §4's expiry rule directly: a share is live only while
// its record's expiry is in the future. A token record outlives its expiry until
// the next sweep, so "the record exists" is not the question being asked.
func TestLiveTunnelShare(t *testing.T) {
	store := tunnel.NewMemStore()
	store.PutToken("live", tunnel.TokenRecord{ExpiresAt: 1000})
	store.PutToken("stale", tunnel.TokenRecord{ExpiresAt: 500})

	cases := []struct {
		name    string
		store   tunnel.Store
		session string
		now     float64
		want    bool
	}{
		{"live share", store, "live", 900, true},
		{"expired share", store, "stale", 900, false},
		{"expiry exactly now is not live", store, "live", 1000, false},
		{"never created", store, "absent", 900, false},
		{"no store at all", nil, "live", 900, false},
	}
	for _, tc := range cases {
		if got := LiveTunnelShare(tc.store, tc.session, tc.now); got != tc.want {
			t.Errorf("%s: LiveTunnelShare = %v, want %v", tc.name, got, tc.want)
		}
	}
}

// A webhook's pattern is refused with the words of the reference, and event_types may
// be null.
func TestAWebhooksPatternIsRefusedInWords(t *testing.T) {
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Webhooks = NewWebhookRegistry(WebhookOptions{AllowLoopbackDestinations: true, Logger: quietLogger()})
	})
	ts.reg.add("s1", "admin1", "public")
	for more, want := range map[string]string{
		`"pattern":null,"event_types":null`: "",
		`"pattern":""`:                      "",
		`"pattern":5`:                       "invalid pattern: not a string",
		`"pattern":"("`:                     "invalid pattern: not a valid regex",
		`"pattern":"(a+)+$"`:                "invalid pattern: may take too long",
		`"pattern":"` + strings.Repeat("é", 257) + `"`: "invalid pattern: longer than 256 characters",
	} {
		rec := ts.do("POST", "/api/sessions/s1/webhooks", `{"url":"http://127.0.0.1/hook",`+more+`}`, adminHeaders())
		said, _ := decodeBody(t, rec.Body.String()).(map[string]any)["detail"].(string)
		if said != want || (rec.Code == http.StatusOK) != (want == "") {
			t.Errorf("%.40s: %d %s", more, rec.Code, rec.Body.String())
		}
	}
}

// TestWebhookEventTypesCorpus replays sessionwebhooks_golden § event_types: a list that
// no event can match is refused, and its webhook not registered.
func TestWebhookEventTypesCorpus(t *testing.T) {
	var rows []struct {
		EventTypes json.RawMessage `json:"event_types"`
		Status     int
		Detail     string
		Listed     int
	}
	decodeCorpus(t, "sessionwebhooks", "event_types", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	for _, row := range rows {
		ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Webhooks = NewWebhookRegistry(WebhookOptions{Logger: quietLogger()})
		})
		ts.reg.add("s1", "admin1", "public")
		rec := ts.do("POST", "/api/sessions/s1/webhooks",
			`{"url":"https://93.184.216.34/hook","event_types":`+string(row.EventTypes)+`}`, adminHeaders())
		said, _ := decodeBody(t, rec.Body.String()).(map[string]any)["detail"].(string)
		listed := len(ts.srv.deps.Webhooks.ListWebhooks("s1"))
		if rec.Code != row.Status || said != row.Detail || listed != row.Listed {
			t.Errorf("%s: %d %q, %d listed, want %+v", row.EventTypes, rec.Code, said, listed, row)
		}
	}
}
