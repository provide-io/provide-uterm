//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package graphical

import (
	"net"
	"net/netip"
	"regexp"
	"strconv"
	"strings"
)

// ParseRfbEndpoint ports GraphicalTargetParsing.ParseRfbEndpoint: accept
// host:port, rfb://host:port, or a dns:/// prefix; require a 1..65535 port.
func ParseRfbEndpoint(rawEndpoint *string) (string, int, error) {
	const malformed = "invalid endpoint; expected host:port or rfb://host:port"
	endpoint := bareEndpoint(rawEndpoint)
	if endpoint == "" {
		return "", 0, newError(CodeInvalid, "endpoint is required for protocol rfb")
	}
	if rest, ok := cutPrefixFold(endpoint, "rfb://"); ok {
		endpoint = rest
	} else if !strings.Contains(endpoint, ":") {
		return "", 0, newError(CodeInvalid, malformed)
	}
	return splitEndpoint(endpoint, malformed)
}

// ParseLitevirtEndpoint ports GraphicalTargetParsing.ParseLitevirtEndpoint.
// Unlike rfb, a litevirt gRPC endpoint carries no wire scheme — it is a plain
// host:port target (optionally prefixed with dns:///).
func ParseLitevirtEndpoint(rawEndpoint *string) (string, int, error) {
	endpoint := bareEndpoint(rawEndpoint)
	if endpoint == "" {
		return "", 0, newError(CodeInvalid, "endpoint is required for protocol litevirt")
	}
	return splitEndpoint(endpoint, "invalid endpoint; expected host:port")
}

// joinEndpoint is host:port as the parsers above read it, an IPv6 host in
// brackets.
func joinEndpoint(host string, port int) string {
	return net.JoinHostPort(host, strconv.Itoa(port))
}

func bareEndpoint(raw *string) string {
	if raw == nil {
		return ""
	}
	endpoint := strings.TrimSpace(*raw)
	endpoint, _ = cutPrefixFold(endpoint, "dns:///")
	return endpoint
}

func cutPrefixFold(s, prefix string) (string, bool) {
	if len(s) >= len(prefix) && strings.EqualFold(s[:len(prefix)], prefix) {
		return s[len(prefix):], true
	}
	return s, false
}

// splitEndpoint reads the host and port at the front of endpoint by the rules
// of CPython's urlsplit, which the reference uses. net/url differs: it refuses
// an IPv6 zone written plainly and accepts a second colon.
func splitEndpoint(endpoint, malformed string) (string, int, error) {
	endpoint = strings.NewReplacer("\t", "", "\r", "", "\n", "").Replace(endpoint)
	if end := strings.IndexAny(endpoint, "/?#"); end >= 0 {
		endpoint = endpoint[:end]
	}
	hostPort := endpoint[strings.LastIndex(endpoint, "@")+1:]
	host, after := hostPort, ""
	outside, inside, bracketed := strings.Cut(hostPort, "[")
	if bracketed {
		host, after, _ = strings.Cut(inside, "]")
	} else if colon := strings.Index(hostPort, ":"); colon >= 0 {
		host, after = hostPort[:colon], hostPort[colon:]
	}
	if strings.ContainsAny(endpoint, "[]") {
		paired := strings.Contains(endpoint, "[") && strings.Contains(endpoint, "]")
		adjoins := outside != "" || (after != "" && after[0] != ':')
		if !paired || (bracketed && adjoins) || !bracketable(host) {
			return "", 0, newError(CodeInvalid, malformed)
		}
	}
	if host == "" {
		return "", 0, newError(CodeInvalid, malformed)
	}
	port, err := strconv.ParseUint(strings.TrimPrefix(after, ":"), 10, 16)
	if err != nil || port == 0 {
		return "", 0, newError(CodeInvalid, "invalid endpoint port")
	}
	name, zone, zoned := strings.Cut(host, "%")
	host = strings.ToLower(name)
	if zoned {
		host += "%" + zone
	}
	return host, int(port), nil
}

var ipvFuturePattern = regexp.MustCompile(`^v[a-fA-F0-9]+\..+$`)

// bracketable reports whether host is what brackets may hold: an IPv6 address
// or an IPvFuture one.
func bracketable(host string) bool {
	if strings.HasPrefix(host, "v") {
		return ipvFuturePattern.MatchString(host)
	}
	addr, err := netip.ParseAddr(host)
	return err == nil && addr.Is6() && !strings.Contains(addr.Zone(), "%")
}
