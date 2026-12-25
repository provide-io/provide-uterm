//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"crypto/tls"
	"fmt"
	"net"
	"net/url"
	"strings"
	"sync"
	"time"
)

// Resolver resolves a hostname to IP address strings.
type Resolver func(ctx context.Context, host string) ([]string, error)

// Route is how one request may leave: the addresses that passed the guard, to be
// tried in order. The host name is never resolved again to connect, because a
// second DNS answer is one nobody checked. Port of _net.EgressRoute.
type Route struct {
	Addresses []string
	// viaProxy sends the request to the guard's proxy, which has addresses of
	// its own, instead.
	viaProxy bool
}

// Guard is the SSRF guard of the webhooks an operator configures, and the
// resolution every other guard builds on. It fails closed: a name that cannot be
// checked has not been cleared.
type Guard struct {
	// Dial opens a connection to a checked address, and TLS verifies it. Nil is
	// a plain dialer and the system's roots.
	Dial DialFunc
	TLS  *tls.Config
	// ResolveTimeout bounds one DNS resolution, so a slow or hostile resolver
	// cannot hang whoever waits for it.
	ResolveTimeout time.Duration
	// ConnectTimeout bounds opening a WebSocket, from the name lookup to the end
	// of the handshake.
	ConnectTimeout time.Duration
	// Proxy, when set, is what every request leaves through but one to this
	// machine. See [ParseProxyURL].
	Proxy *url.URL

	resolver Resolver
	now      func() float64 // wall-clock seconds

	mu    sync.Mutex
	cache map[string]cacheEntry
}

type cacheEntry struct {
	at    float64
	addrs []string
}

// dnsTTLS bounds the per-host DNS cache. Port of _EGRESS_DNS_TTL_S.
const dnsTTLS = 60.0

// NewGuard builds a guard. A nil resolver is the system's, a nil clock the wall
// clock.
func NewGuard(resolver Resolver, now func() float64) *Guard {
	if resolver == nil {
		resolver = net.DefaultResolver.LookupHost
	}
	if now == nil {
		now = func() float64 { return float64(time.Now().UnixNano()) / 1e9 }
	}
	return &Guard{
		ResolveTimeout: 5 * time.Second,  // _EGRESS_RESOLVE_TIMEOUT_S
		ConnectTimeout: 10 * time.Second, // _CONNECT_TIMEOUT_S
		resolver:       resolver, now: now, cache: map[string]cacheEntry{},
	}
}

// resolve runs the resolver under a hard timeout: one that ignores its context
// is abandoned.
func (g *Guard) resolve(ctx context.Context, host string) ([]string, error) {
	ctx, cancel := context.WithTimeout(ctx, g.ResolveTimeout)
	defer cancel()
	type answer struct {
		addrs []string
		err   error
	}
	answered := make(chan answer, 1)
	go func() {
		addrs, err := g.resolver(ctx, host)
		answered <- answer{addrs, err}
	}()
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case a := <-answered:
		return a.addrs, a.err
	}
}

// resolveCached is resolve behind a cache, which spares the resolver a storm of
// identical questions. Port of _resolve_cached.
func (g *Guard) resolveCached(ctx context.Context, host string) ([]string, error) {
	now := g.now()
	g.mu.Lock()
	entry, ok := g.cache[host]
	g.mu.Unlock()
	if ok && now-entry.at < dnsTTLS {
		return entry.addrs, nil
	}
	addrs, err := g.resolve(ctx, host)
	if err != nil {
		return nil, err
	}
	g.mu.Lock()
	g.cache[host] = cacheEntry{at: now, addrs: addrs}
	g.mu.Unlock()
	return addrs, nil
}

// Addresses returns the addresses of host: itself when it is one, else what it
// resolves to, from the cache if cached is set. Without an answer the error is a
// [BlockedError] saying unresolved.
func (g *Guard) Addresses(ctx context.Context, host string, cached bool, unresolved string) ([]string, error) {
	if literal := ParseIP(host); literal != nil {
		return []string{literal.String()}, nil
	}
	resolve := g.resolve
	if cached {
		resolve = g.resolveCached
	}
	addrs, err := resolve(ctx, host)
	if err != nil || len(addrs) == 0 {
		return nil, &BlockedError{Msg: unresolved}
	}
	return addrs, nil
}

// WebhookRoute is the route to a webhook an operator configured, or a
// [BlockedError] when its host is not safe to reach. Only cloud metadata is
// refused: a policy engine may well be internal. The request must follow the
// route returned (see [Guard.Client]) and not look the name up again. Port of
// assert_webhook_target_allowed.
func (g *Guard) WebhookRoute(ctx context.Context, rawURL string) (Route, error) {
	shown := DisplayURL(rawURL)
	parsed, err := url.Parse(rawURL)
	if err != nil {
		// Not cleared: whatever sends the request might still find a host in it.
		return Route{}, blocked("webhook target %q is not a valid URL", shown)
	}
	host := strings.ToLower(strings.Trim(strings.TrimSpace(parsed.Hostname()), "[]"))
	if host == "" {
		return Route{}, blocked("webhook target %q has no host", shown)
	}
	if g.Proxy != nil {
		return g.RouteViaProxy(host, func(ip net.IP) bool { return !IsMetadata(ip) })
	}
	addresses, err := g.Addresses(ctx, host, true, fmt.Sprintf("webhook target %q could not be resolved", shown))
	if err != nil {
		return Route{}, err
	}
	for _, address := range addresses {
		ip := ParseIP(address)
		if ip == nil {
			return Route{}, blocked("webhook target %q resolves to an unreadable address", shown)
		}
		if IsMetadata(ip) {
			return Route{}, blocked("webhook target %q resolves to a blocked metadata address", shown)
		}
	}
	return Route{Addresses: addresses}, nil
}

func blocked(format string, args ...any) error {
	return &BlockedError{Msg: fmt.Sprintf(format, args...)}
}
