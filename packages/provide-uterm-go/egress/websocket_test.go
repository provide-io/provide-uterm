//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"bufio"
	"context"
	"crypto/tls"
	"crypto/x509"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"reflect"
	"strconv"
	"strings"
	"testing"
	"time"
)

// A tunnelDial is what one opened WebSocket reached.
type tunnelDial struct {
	Dialled *string
	Port    int
	Host    string
	TLS     bool
	Proxy   *string
}

// listen plays the server at the end of a dial: the proxy, if one was dialled,
// and behind it whoever gets the handshake.
func listen(t *testing.T, conn net.Conn, address string, dialled *tunnelDial) {
	t.Helper()
	defer func() { _ = conn.Close() }()
	read := bufio.NewReader(conn)
	if dialled.Proxy != nil {
		asked, err := http.ReadRequest(read)
		if err != nil || asked.Method != http.MethodConnect {
			t.Errorf("the proxy was asked %v, %v", asked, err)
			return
		}
		address = asked.Host
		_, _ = io.WriteString(conn, "HTTP/1.1 200 OK\r\n\r\n")
	}
	host, port, err := net.SplitHostPort(address)
	if err != nil {
		t.Error(err)
	}
	dialled.Dialled = &host
	dialled.Port, _ = strconv.Atoi(port)
	first, _ := read.Peek(1)
	if dialled.TLS = len(first) == 1 && first[0] == 22; dialled.TLS { // a handshake record
		_ = tls.Server(&readFrom{conn, read}, &tls.Config{
			MinVersion: tls.VersionTLS12,
			GetConfigForClient: func(hello *tls.ClientHelloInfo) (*tls.Config, error) {
				dialled.Host = hello.ServerName // empty for an address
				return nil, io.EOF
			},
		}).Handshake()
		return
	}
	if req, err := http.ReadRequest(read); err == nil {
		dialled.Host = strings.Split(req.Host, ":")[0]
	}
}

// readFrom is a connection of which the first bytes are in a buffer.
type readFrom struct {
	net.Conn
	read io.Reader
}

func (r *readFrom) Read(p []byte) (int, error) { return r.read.Read(p) }

// TestTunnelEndpointCorpus: the WebSocket to a URL that another server named is
// opened at the addresses that were checked, or through the operator's proxy.
func TestTunnelEndpointCorpus(t *testing.T) {
	var rows []struct {
		Endpoint string  `json:"ws_endpoint"`
		ProxyURL *string `json:"egress_proxy_url"`
		Resolved []string
		tunnelDial
	}
	corpus(t, "webhookanswers", "tunnel_endpoint", &rows)
	for _, row := range rows {
		guard := NewGuard(answering(row.Resolved...), nil)
		if row.ProxyURL != nil {
			guard.Proxy, _ = url.Parse(*row.ProxyURL)
		}
		var dialled tunnelDial
		done := make(chan struct{})
		guard.Dial = func(_ context.Context, _, address string) (net.Conn, error) {
			if guard.Proxy != nil && address == guard.Proxy.Host {
				dialled.Proxy = row.ProxyURL
			}
			here, there := net.Pipe()
			go func() {
				defer close(done)
				listen(t, there, address, &dialled)
			}()
			return here, nil
		}
		client, err := guard.WebSocketClient(t.Context(), row.Endpoint)
		if err != nil {
			if row.Dialled != nil || !isBlocked(err) {
				t.Errorf("%s: %v", row.Endpoint, err)
			}
			continue
		}
		req := get(t.Context(), t, "http"+strings.TrimPrefix(row.Endpoint, "ws"))
		if resp, err := client.Do(req); err == nil {
			_ = resp.Body.Close()
		}
		<-done
		if dialled.TLS && net.ParseIP(row.Host) != nil && dialled.Host == "" {
			dialled.Host = row.Host // TLS names no address
		}
		if !reflect.DeepEqual(dialled, row.tunnelDial) {
			t.Errorf("%s by %v: %+v, want %+v", row.Endpoint, row.ProxyURL, dialled, row.tunnelDial)
		}
	}
}

// An address that nobody has checked is not gone to.
func TestWebSocketClientFollowsNoRedirect(t *testing.T) {
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests++
		http.Redirect(w, r, "/elsewhere", http.StatusTemporaryRedirect)
	}))
	defer server.Close()
	client, err := NewGuard(nil, nil).WebSocketClient(t.Context(), "ws"+strings.TrimPrefix(server.URL, "http"))
	if err != nil {
		t.Fatal(err)
	}
	if client.Timeout != 10*time.Second {
		t.Errorf("a server has %s to answer", client.Timeout)
	}
	resp, err := client.Do(get(t.Context(), t, server.URL))
	if err != nil {
		t.Fatal(err)
	}
	_ = resp.Body.Close()
	if requests != 1 || resp.StatusCode != http.StatusTemporaryRedirect {
		t.Errorf("status %d after %d requests", resp.StatusCode, requests)
	}
}

// A proxy is told who asks, over TLS if it has it, and one that gives no tunnel
// is not taken for the server behind it.
func TestAWebSocketThroughAProxy(t *testing.T) {
	for name, tc := range map[string]struct {
		user   *url.Userinfo
		secure bool
		answer func(conn net.Conn)
		fails  string
	}{
		"credentials": {user: url.UserPassword("ops", "hunter2")},
		"over TLS":    {user: url.User("ops"), secure: true},
		"refused": {fails: "the egress proxy answered 403", answer: func(conn net.Conn) {
			_, _ = io.WriteString(conn, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
		}},
		"cut off": {fails: "EOF", answer: func(net.Conn) {}},
	} {
		var asked string
		handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Method != http.MethodConnect {
				_, _ = io.WriteString(w, "through to "+r.Host)
				return
			}
			user, password, _ := (&http.Request{Header: http.Header{
				"Authorization": r.Header["Proxy-Authorization"],
			}}).BasicAuth()
			asked = user + ":" + password
			conn, _, err := http.NewResponseController(w).Hijack()
			if err != nil {
				t.Error(err)
				return
			}
			defer func() { _ = conn.Close() }()
			if tc.answer != nil {
				tc.answer(conn)
				return
			}
			_, _ = io.WriteString(conn, "HTTP/1.1 200 OK\r\n\r\n")
			if _, err := http.ReadRequest(bufio.NewReader(conn)); err == nil {
				_, _ = io.WriteString(conn, "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nthrough")
			}
		})
		proxy := httptest.NewUnstartedServer(handler)
		guard := NewGuard(answering(), nil)
		if proxy.Start(); tc.secure {
			proxy.Close()
			proxy = httptest.NewTLSServer(handler)
			roots := x509.NewCertPool()
			roots.AddCert(proxy.Certificate())
			guard.TLS = &tls.Config{RootCAs: roots, MinVersion: tls.VersionTLS12}
		}
		guard.Proxy, _ = url.Parse(proxy.URL)
		guard.Proxy.User = tc.user
		client, err := guard.WebSocketClient(t.Context(), "ws://relay.example/t")
		if err != nil {
			t.Fatal(err)
		}
		resp, err := client.Do(get(t.Context(), t, "http://relay.example/t"))
		if tc.fails != "" {
			if err == nil || !strings.HasSuffix(err.Error(), tc.fails) {
				t.Errorf("%s: %v", name, err)
			}
		} else if err != nil {
			t.Errorf("%s: %v", name, err)
		} else {
			body, _ := io.ReadAll(resp.Body)
			_ = resp.Body.Close()
			password, _ := tc.user.Password()
			if string(body) != "through" || asked != tc.user.Username()+":"+password {
				t.Errorf("%s: %q, asked by %q", name, body, asked)
			}
		}
		proxy.Close()
	}
}

// One that cannot be reached, or has a certificate nobody vouches for, gets
// neither the request nor the credentials.
func TestAWebSocketThroughNoProxy(t *testing.T) {
	secure := httptest.NewTLSServer(http.NotFoundHandler())
	defer secure.Close()
	for _, proxy := range []string{"http://169.254.169.254:80", secure.URL} {
		guard := NewGuard(answering(), nil)
		guard.Proxy, _ = url.Parse(proxy)
		client, err := guard.WebSocketClient(t.Context(), "ws://relay.example/t")
		if err != nil {
			t.Fatal(err)
		}
		if resp, err := client.Do(get(t.Context(), t, "http://relay.example/t")); err == nil {
			_ = resp.Body.Close()
			t.Errorf("reached relay.example through %s", proxy)
		}
	}
}
