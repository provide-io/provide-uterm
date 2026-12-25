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
	"errors"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strconv"
	"sync"
	"sync/atomic"
	"testing"
	"time"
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

// hookCertificate is good for hook.example and for the literal address of the
// corpus, and for nothing else.
func hookCertificate(t *testing.T) (tls.Certificate, *x509.CertPool) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{
		SerialNumber: big.NewInt(1), NotAfter: time.Now().Add(time.Hour), IsCA: true, BasicConstraintsValid: true,
		DNSNames: []string{"hook.example"}, IPAddresses: []net.IP{net.ParseIP("93.184.216.34")},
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

		m := NewWebhookRegistry(WebhookOptions{
			Guard: NewEgressGuard(fixedResolver(row.Resolved...), nil), RetryDelays: []time.Duration{},
		})
		var dials []webhookDial
		m.dial = func(ctx context.Context, network, hostPort string) (net.Conn, error) {
			address, port, _ := net.SplitHostPort(hostPort)
			number, _ := strconv.Atoi(port)
			dials = append(dials, webhookDial{Address: address, Port: number})
			if slices.Contains(row.Unreachable, address) {
				return nil, errors.New("refused")
			}
			return (&net.Dialer{}).DialContext(ctx, network, server.Listener.Addr().String())
		}
		m.transport = func(addresses []string) http.RoundTripper {
			transport, _ := m.pinnedTransport(addresses).(*http.Transport)
			transport.TLSClientConfig = &tls.Config{RootCAs: pool, MinVersion: tls.VersionTLS12}
			return transport
		}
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

// A transport with nowhere to go says so.
func TestWebhookTransportWithoutAddresses(t *testing.T) {
	m := NewWebhookRegistry(WebhookOptions{RetryDelays: []time.Duration{}})
	if m.attempt(&webhookEntry{url: "http://hook.example/in"}, nil, []byte("{}"), http.Header{}, 0) {
		t.Error("delivered to no address")
	}
}

// The name of the local host is answered without asking anybody.
func TestWebhookLocalhostIsPinnedToLoopback(t *testing.T) {
	guard := NewEgressGuard(fixedResolver("93.184.216.34"), nil)
	addresses, loopback, err := guard.CheckWebhookDestination(context.Background(), "http://api.localhost/x", true)
	if err != nil || !loopback || !slices.Equal(addresses, []string{"127.0.0.1", "::1"}) {
		t.Errorf("%v %v %v", addresses, loopback, err)
	}
}
