//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"bufio"
	"context"
	"crypto/tls"
	"encoding/base64"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"time"
)

// webSocketTimeout bounds opening a WebSocket, from the name lookup to the end
// of the handshake. Port of _CONNECT_TIMEOUT_S.
const webSocketTimeout = 10 * time.Second

// WebSocketClient returns the client to open the WebSocket at endpoint with, a
// URL that another server named. It reaches the addresses that were checked, or
// the guard's proxy, which it asks for a tunnel whether the WebSocket is one
// over TLS or not: a proxy passes on no upgrade in a plain request. It takes no
// proxy from the environment and follows no redirect. An endpoint that is not
// allowed is a [BlockedError]. Port of _ws.connect_checked.
func (g *Guard) WebSocketClient(ctx context.Context, endpoint string) (*http.Client, error) {
	route, err := g.WebhookRoute(ctx, endpoint)
	if err != nil {
		return nil, err
	}
	// Readable, as the guard has read it.
	if parsed, _ := url.Parse(endpoint); parsed.Scheme != "ws" && parsed.Scheme != "wss" {
		return nil, blocked("%q is not the URL of a WebSocket", DisplayURL(endpoint))
	}
	dial := g.Dial
	if dial == nil {
		dial = (&net.Dialer{}).DialContext
	}
	return &http.Client{
		Timeout: webSocketTimeout,
		Transport: &http.Transport{
			DisableKeepAlives: true,
			TLSClientConfig:   g.TLS,
			DialContext: func(ctx context.Context, network, hostPort string) (net.Conn, error) {
				if route.viaProxy {
					return g.tunnel(ctx, dial, network, hostPort)
				}
				share := webSocketTimeout / time.Duration(len(route.Addresses))
				return DialFirst(ctx, dial, network, hostPort, route.Addresses, share)
			},
		},
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}, nil
}

// tunnel has g.Proxy connect to hostPort.
func (g *Guard) tunnel(ctx context.Context, dial DialFunc, network, hostPort string) (net.Conn, error) {
	addresses := g.proxyAddresses(ctx)
	share := webSocketTimeout / time.Duration(max(len(addresses), 1))
	conn, err := DialFirst(ctx, dial, network, g.Proxy.Host, addresses, share)
	if err != nil {
		return nil, err
	}
	if g.Proxy.Scheme == "https" {
		config := &tls.Config{MinVersion: tls.VersionTLS12}
		if g.TLS != nil {
			config = g.TLS.Clone()
		}
		config.ServerName = g.Proxy.Hostname()
		conn = tls.Client(conn, config)
	}
	// Whoever waits for the connection gives up at the same time.
	_ = conn.SetDeadline(time.Now().Add(webSocketTimeout))
	if err := g.askForTunnel(conn, hostPort); err != nil {
		_ = conn.Close()
		return nil, err
	}
	_ = conn.SetDeadline(time.Time{})
	return conn, nil
}

func (g *Guard) askForTunnel(conn net.Conn, hostPort string) error {
	req := &http.Request{Method: http.MethodConnect, URL: &url.URL{Opaque: hostPort}, Host: hostPort, Header: http.Header{}}
	if user := g.Proxy.User; user != nil {
		password, _ := user.Password()
		credentials := base64.StdEncoding.EncodeToString([]byte(user.Username() + ":" + password))
		req.Header.Set("Proxy-Authorization", "Basic "+credentials)
	}
	if err := req.Write(conn); err != nil {
		return err
	}
	// Nothing after the answer is lost with the reader: in a tunnel to a server
	// of WebSockets the client speaks first.
	resp, err := http.ReadResponse(bufio.NewReader(conn), req)
	if err != nil {
		return err
	}
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("the egress proxy answered %d", resp.StatusCode)
	}
	return nil
}
