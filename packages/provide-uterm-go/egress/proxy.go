//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
)

// ProxyURL is security.egress_proxy_url: the HTTP proxy every request this
// package sends leaves through. It may hold credentials, so every way of
// printing it masks them. [ParseProxyURL] reads it.
type ProxyURL string

// String is the URL as it may be shown. Port of mask_egress_proxy_url.
func (u ProxyURL) String() string {
	value := string(u)
	at := strings.LastIndex(value, "@")
	if at == -1 {
		return value
	}
	scheme, _, _ := strings.Cut(value, "://")
	return scheme + "://***@" + value[at+1:]
}

// GoString is String for %#v.
func (u ProxyURL) GoString() string { return strconv.Quote(u.String()) }

// MarshalText is String for JSON and TOML.
func (u ProxyURL) MarshalText() ([]byte, error) { return []byte(u.String()), nil }

// LogValue is String for structured logs.
func (u ProxyURL) LogValue() slog.Value { return slog.StringValue(u.String()) }

var spaceControlOrBackslash = regexp.MustCompile(`[\x00-\x20\x7f\\]`)

// ParseProxyURL reads value, which has to name an HTTP proxy. The address is the
// operator's choice, so it may be private or loopback, but never cloud metadata.
// No error quotes any part of the value: what is wrong with it may be that its
// password is in the wrong place. Port of validate_egress_proxy_url.
func ParseProxyURL(value ProxyURL) (*url.URL, error) {
	text := string(value)
	if spaceControlOrBackslash.MatchString(text) {
		return nil, errors.New("security.egress_proxy_url must not contain spaces, control characters or backslashes")
	}
	parsed, err := url.Parse(text)
	var port uint64
	if err == nil && parsed.Port() != "" {
		port, err = strconv.ParseUint(parsed.Port(), 10, 16)
	}
	if err != nil {
		// Not wrapped: the error quotes the part it could not read.
		return nil, errors.New("security.egress_proxy_url must be http(s)://host:port with a valid port")
	}
	if parsed.Scheme != "http" && parsed.Scheme != "https" {
		return nil, errors.New("security.egress_proxy_url must use http or https")
	}
	if parsed.Hostname() == "" || strings.Count(text, "@") > 1 {
		return nil, errors.New("security.egress_proxy_url must include a host")
	}
	if port == 0 {
		return nil, errors.New("security.egress_proxy_url must include a port between 1 and 65535")
	}
	if (parsed.Path != "" && parsed.Path != "/") || strings.ContainsAny(text, "?#") {
		return nil, errors.New("security.egress_proxy_url must not have a path, a query or a fragment")
	}
	addresses, err := addressesInHost(parsed.Hostname())
	if err != nil || slices.ContainsFunc(addresses, IsMetadata) {
		return nil, errors.New("security.egress_proxy_url host is not allowed")
	}
	return parsed, nil
}

// RouteViaProxy is the route to host when requests leave through g.Proxy. An
// address written in the URL is judged by allowed, as it is without a proxy. Any
// other name is not resolved here: the proxy resolves it, and is responsible for
// refusing internal addresses. Loopback means this machine, not the proxy's, so
// where it is allowed it is dialled directly. Port of route_via_proxy.
func (g *Guard) RouteViaProxy(host string, allowed func(net.IP) bool) (Route, error) {
	written, err := addressesInHost(host)
	if err != nil {
		return Route{}, blocked("webhook host %q is not allowed", host)
	}
	addresses := make([]string, 0, len(written))
	thisMachine := false
	for _, ip := range written {
		if !allowed(ip) {
			return Route{}, blocked("webhook host %q is a blocked address", host)
		}
		thisMachine = thisMachine || isThisMachine(ip)
		addresses = append(addresses, ip.String())
	}
	if thisMachine {
		return Route{Addresses: addresses}, nil
	}
	return Route{viaProxy: true}, nil
}

// proxyAddresses are the addresses to reach the proxy at, and none if it has
// none to use. That is an unreachable proxy, not a refused target, so it is left
// to the connection to fail. Port of _proxy_addresses.
func (g *Guard) proxyAddresses(ctx context.Context) []string {
	addresses, err := g.Addresses(ctx, strings.TrimSuffix(g.Proxy.Hostname(), "."), true, "the egress proxy could not be resolved")
	if err != nil || slices.ContainsFunc(addresses, func(address string) bool {
		ip := ParseIP(address)
		return ip == nil || IsMetadata(ip)
	}) {
		return nil
	}
	return addresses
}

// isThisMachine reports whether connecting to ip reaches this machine, which
// the unspecified address does too.
func isThisMachine(ip net.IP) bool {
	ip = Unwrap(ip)
	return ip.IsLoopback() || ip.IsUnspecified()
}

var (
	hostName = regexp.MustCompile(`^[a-z0-9_-]+(\.[a-z0-9_-]+)*$`)
	number   = regexp.MustCompile(`^([0-9]+|0x[0-9a-f]*)$`)
)

// addressesInHost returns the addresses host means without asking DNS, and none
// for any other name. It is for a request whose name somebody else resolves.
// localhost and *.localhost are loopback. The metadata name is an error, and so
// is a host that others could read as an address this function does not see: the
// numeric spellings of IPv4 (127.1, 0x7f.1), and anything but plain ASCII
// labels. Port of addresses_in_host.
func addressesInHost(host string) ([]net.IP, error) {
	name := strings.ToLower(strings.TrimSuffix(host, "."))
	if name == "localhost" || strings.HasSuffix(name, ".localhost") {
		return []net.IP{net.IPv4(127, 0, 0, 1), net.IPv6loopback}, nil
	}
	if ip := ParseIP(name); ip != nil {
		return []net.IP{ip}, nil
	}
	last := name[strings.LastIndex(name, ".")+1:]
	if name == MetadataHost || !hostName.MatchString(name) || number.MatchString(last) {
		return nil, errors.New("host is not allowed")
	}
	return nil, nil
}
