//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"fmt"
	"net"
	"net/url"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// EgressGuard is the SSRF / DNS-rebinding egress guard. Port of
// provide.uterm.server.egress (+ _net). SECURITY-CRITICAL: the IP-block logic
// and fail-closed behavior mirror the Python guard exactly. Never weaken a
// check — cloud-metadata IPs are ALWAYS blocked; private/loopback/link-local/
// multicast/reserved/unspecified are blocked only when blockPrivate is set.
//
// The embedded guard resolves names, rules on the webhooks an operator
// configures, and sends requests along the routes that were checked. This type
// adds the stricter rules of connector targets and session webhooks.
type EgressGuard struct{ *egress.Guard }

// EgressResolver resolves a hostname to IP address strings. Overridable in
// tests; nil selects the system's resolver.
type EgressResolver = egress.Resolver

// NewEgressGuard builds a guard. A nil resolver uses net.DefaultResolver; a nil
// clock uses the wall clock.
func NewEgressGuard(resolver EgressResolver, now func() float64) *EgressGuard {
	return &EgressGuard{egress.NewGuard(resolver, now)}
}

// ── IP classification (metadata always / private-when-flag) ─────────────────

// blockedPrivateV4 + blockedPrivateV6 are the exact union of CPython's
// ipaddress is_private / is_loopback / is_link_local / is_multicast /
// is_reserved / is_unspecified network constants (Python 3.13). The embedded
// IPv4-carrying IPv6 forms (::ffff:0.0.0.0/96 mapped, 2002::/16 6to4) are
// intentionally omitted here because egress.Unwrap rewrites them to their IPv4
// before classification.
var blockedPrivateV4 = mustCIDRs(
	"0.0.0.0/8", "10.0.0.0/8", "127.0.0.0/8", "169.254.0.0/16", "172.16.0.0/12",
	"192.0.0.0/24", "192.0.0.170/31", "192.0.2.0/24", "192.168.0.0/16",
	"198.18.0.0/15", "198.51.100.0/24", "203.0.113.0/24", "240.0.0.0/4",
	"255.255.255.255/32",
	"224.0.0.0/4", // multicast
	// RFC 6598 carrier-grade NAT. Deliberately NOT inherited from CPython:
	// ipaddress.ip_address("100.64.0.1").is_private is False, so a set derived
	// from is_private — as the rest of this list is — omits it. That is a gap in
	// the derivation rather than an allowance. CGNAT space carries real
	// infrastructure on carrier and container networks and is exactly what an
	// SSRF pivot wants. See conformance/EGRESS_GUARD.md §1.
	"100.64.0.0/10",
)

var blockedPrivateV6 = mustCIDRs(
	// is_private
	"::1/128", "::/128", "64:ff9b:1::/48", "100::/64", "2001::/23",
	"2001:db8::/32", "3fff::/20", "fc00::/7", "fe80::/10",
	// is_multicast
	"ff00::/8",
	// is_reserved
	"::/8", "100::/8", "200::/7", "400::/6", "800::/5", "1000::/4", "4000::/3",
	"6000::/3", "8000::/3", "a000::/3", "c000::/3", "e000::/4", "f000::/5",
	"f800::/6", "fe00::/9",
)

func mustCIDR(s string) *net.IPNet {
	_, n, err := net.ParseCIDR(s)
	if err != nil {
		panic("egress: bad CIDR " + s)
	}
	return n
}

func mustCIDRs(ss ...string) []*net.IPNet {
	out := make([]*net.IPNet, 0, len(ss))
	for _, s := range ss {
		out = append(out, mustCIDR(s))
	}
	return out
}

func isBlockedPrivate(ip net.IP) bool {
	nets := blockedPrivateV6
	if ip.To4() != nil {
		nets = blockedPrivateV4
	}
	for _, n := range nets {
		if n.Contains(ip) {
			return true
		}
	}
	return false
}

// checkResolvedIP ports egress._check_resolved_ip: decode any embedded IPv4,
// block metadata always, block private/loopback/etc when blockPrivate.
func checkResolvedIP(ip net.IP, blockPrivate bool, onMetadata, onPrivate string) error {
	ip = egress.Unwrap(ip)
	if egress.IsMetadata(ip) {
		return &EgressBlockedError{Msg: onMetadata}
	}
	if blockPrivate && isBlockedPrivate(ip) {
		return &EgressBlockedError{Msg: onPrivate}
	}
	return nil
}

// ── public guard surface ────────────────────────────────────────────────────

// AssertIPAllowed ports egress.assert_ip_allowed: validate an ALREADY-RESOLVED
// literal peer IP with no DNS lookup (connector post-connect / M3 rebinding
// mitigation). Metadata is always blocked; private ranges only when
// blockPrivate. A non-parseable input is a caller bug (returns a plain error).
func AssertIPAllowed(ipStr string, blockPrivate bool) error {
	trimmed := strings.Trim(strings.TrimSpace(ipStr), "[]")
	ip := egress.ParseIP(trimmed)
	if ip == nil {
		return fmt.Errorf("invalid IP address: %q", ipStr)
	}
	return checkResolvedIP(ip, blockPrivate,
		fmt.Sprintf("connector peer %q is a blocked metadata address", ipStr),
		fmt.Sprintf("connector peer %q is a blocked internal address", ipStr))
}

// AssertConnectorTargetAllowed ports egress.assert_connector_target_allowed:
// validate a connector target host (literal IP or DNS name). Every resolved
// address is checked; resolution failure fails closed.
func (g *EgressGuard) AssertConnectorTargetAllowed(ctx context.Context, host string, blockPrivate bool) error {
	_, err := g.checkedConnectorAddresses(ctx, host, blockPrivate)
	return err
}

// checkedConnectorAddresses is AssertConnectorTargetAllowed returning the
// addresses that were checked. A caller that dials one of them rather than host
// cannot be sent anywhere else by a second DNS answer.
func (g *EgressGuard) checkedConnectorAddresses(ctx context.Context, host string, blockPrivate bool) ([]string, error) {
	h := strings.Trim(strings.TrimSpace(host), "[]")
	addresses, err := g.Addresses(ctx, h, false,
		fmt.Sprintf("could not resolve connector host %q", host))
	if err != nil {
		return nil, err
	}
	for _, addr := range addresses {
		ip := egress.ParseIP(addr)
		if ip == nil {
			return nil, &EgressBlockedError{
				Msg: fmt.Sprintf("connector target %q resolves to an unreadable address", host)}
		}
		if err := checkResolvedIP(ip, blockPrivate,
			fmt.Sprintf("connector target %q resolves to a blocked metadata address", host),
			fmt.Sprintf("connector target %q resolves to a blocked internal address", host)); err != nil {
			return nil, err
		}
	}
	return addresses, nil
}

// AssertSessionEgressAllowed ports egress.assert_session_egress_allowed: derive
// the outbound host from a connector type + config and egress-guard it. This is
// the single chokepoint enforcing security.block_private_connector_targets.
func (g *EgressGuard) AssertSessionEgressAllowed(
	ctx context.Context, connectorType string, connectorConfig map[string]any, blockPrivate bool,
) error {
	var targetHost string
	switch connectorType {
	case "ssh", "telnet":
		if connectorType == "ssh" && connectorConfig["client_key_path"] != nil { // pragma: allowlist secret
			return &EgressBlockedError{Msg: "ssh connector_config.client_key_path is not supported"}
		}
		if h, ok := connectorConfig["host"].(string); ok {
			targetHost = h
		} else if connectorConfig["host"] != nil {
			targetHost = fmt.Sprintf("%v", connectorConfig["host"])
		}
	case "websocket":
		raw, present := connectorConfig["url"]
		if !present || raw == nil {
			return &EgressBlockedError{Msg: "websocket connector requires connector_config.url"}
		}
		parsed, perr := url.Parse(fmt.Sprintf("%v", raw))
		if perr != nil || (parsed.Scheme != "ws" && parsed.Scheme != "wss") {
			return &EgressBlockedError{Msg: "websocket connector_config.url scheme must be ws or wss"}
		}
		targetHost = parsed.Hostname()
		if targetHost == "" {
			return &EgressBlockedError{Msg: "websocket connector_config.url must include a host"}
		}
	}
	if targetHost == "" {
		return nil
	}
	return g.AssertConnectorTargetAllowed(ctx, targetHost, blockPrivate)
}
