//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package egress decides where a request the server makes on somebody's behalf
// may go, and sends it there and nowhere else. The rules are
// conformance/EGRESS_GUARD.md; the reference is provide.uterm.server.egress,
// _net, _http and egress_proxy.
package egress

import (
	"net"
	"net/netip"
)

// BlockedError is the refusal of a destination. Port of EgressBlockedError.
type BlockedError struct{ Msg string }

func (e *BlockedError) Error() string { return e.Msg }

// metadataIPs ports _net._METADATA_IPS: the cloud-metadata services, which no
// outbound connection may reach.
var metadataIPs = []net.IP{
	net.ParseIP("169.254.169.254"),
	net.ParseIP("100.100.100.200"),
	net.ParseIP("fd00:ec2::254"),
}

// MetadataHost is the one name that means cloud metadata without being resolved.
const MetadataHost = "metadata.google.internal"

var nat64WellKnown = net.IPNet{IP: net.ParseIP("64:ff9b::"), Mask: net.CIDRMask(96, 128)}

// ParseIP reads an address literal without its IPv6 zone id, or returns nil. A
// zone id names the interface to leave by, not a different destination, so no
// deny list may see it as part of the address.
func ParseIP(text string) net.IP {
	addr, err := netip.ParseAddr(text)
	if err != nil {
		return nil
	}
	return net.IP(addr.WithZone("").AsSlice()).To16()
}

// Unwrap returns the IPv4 address ip carries, as an IPv4-mapped, 6to4, NAT64
// (well-known prefix) or deprecated IPv4-compatible address, or ip itself.
// Port of _policy_address.
func Unwrap(ip net.IP) net.IP {
	if v4 := ip.To4(); v4 != nil {
		return v4
	}
	v6 := ip.To16()
	if v6 == nil {
		return ip
	}
	if v6[0] == 0x20 && v6[1] == 0x02 {
		return v6[2:6]
	}
	if nat64WellKnown.Contains(v6) {
		return v6[12:]
	}
	if v6.IsUnspecified() || v6.IsLoopback() {
		return v6
	}
	for _, b := range v6[:12] {
		if b != 0 {
			return v6
		}
	}
	return v6[12:]
}

// IsMetadata reports whether ip, in whatever wrapper, is a cloud-metadata
// service. Port of is_metadata_address.
func IsMetadata(ip net.IP) bool {
	ip = Unwrap(ip)
	for _, metadata := range metadataIPs {
		if metadata.Equal(ip) {
			return true
		}
	}
	return false
}
