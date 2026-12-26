//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"net/netip"
	"syscall"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

type peerCheckKey struct{}

// WithPeerCheck returns a context in which every transport asks allowed about
// each address before it connects to it, and does not when that is an error.
// Unlike a check of the host's name, no second DNS answer gets around it.
func WithPeerCheck(ctx context.Context, allowed func(ip string) error) context.Context {
	return context.WithValue(ctx, peerCheckKey{}, allowed)
}

// dialer returns a dialer that keeps to ctx's peer check, if it has one.
func dialer(ctx context.Context, timeout time.Duration) *net.Dialer {
	d := &net.Dialer{Timeout: timeout}
	if allowed, ok := ctx.Value(peerCheckKey{}).(func(string) error); ok {
		d.Control = func(_, address string, _ syscall.RawConn) error {
			peer, err := netip.ParseAddrPort(address)
			if err != nil {
				return fmt.Errorf("the address to connect to is unreadable: %w", err)
			}
			return allowed(peer.Addr().WithZone("").String())
		}
	}
	return d
}

// httpClient returns a client whose connections are made by [dialer]. It follows no
// redirect.
func httpClient(ctx context.Context) *http.Client {
	return egress.NamedClient(&http.Transport{
		Proxy:       http.ProxyFromEnvironment,
		DialContext: dialer(ctx, 0).DialContext,
		// One client serves one handshake; what is left of a refused one goes.
		DisableKeepAlives: true,
	})
}
