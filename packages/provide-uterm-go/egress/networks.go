//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import "net"

// internal are the networks that Python's ipaddress calls private, loopback, link-local,
// reserved or unspecified, and public the exceptions that it makes inside of them: anycast
// addresses and networks that are on the internet.
var (
	internal = networks(
		"0.0.0.0/8", "10.0.0.0/8", "127.0.0.0/8", "169.254.0.0/16", "172.16.0.0/12",
		"192.0.0.0/24", "192.0.2.0/24", "192.168.0.0/16", "198.18.0.0/15",
		"198.51.100.0/24", "203.0.113.0/24", "240.0.0.0/4",
		"::/8", "100::/8", "200::/7", "400::/6", "800::/5", "1000::/4",
		"2001::/23", "2001:db8::/32", "2002::/16", "3fff::/20",
		"4000::/3", "6000::/3", "8000::/3", "a000::/3", "c000::/3",
		"e000::/4", "f000::/5", "f800::/6", "fc00::/7", "fe00::/9", "fe80::/10",
	)
	public = networks(
		"192.0.0.9/32", "192.0.0.10/32",
		"2001:1::1/128", "2001:1::2/128", "2001:3::/32", "2001:4:112::/48", "2001:20::/28", "2001:30::/28",
	)
)

func networks(list ...string) []*net.IPNet {
	out := make([]*net.IPNet, 0, len(list))
	for _, text := range list {
		_, network, err := net.ParseCIDR(text)
		if err != nil {
			panic("egress: " + err.Error())
		}
		out = append(out, network)
	}
	return out
}

func within(ip net.IP, list []*net.IPNet) bool {
	for _, network := range list {
		if network.Contains(ip) {
			return true
		}
	}
	return false
}

// IsInternal reports whether ip is an address that is not on the internet: private,
// loopback, link-local, reserved or none at all. An IPv4 address in IPv6 form counts as what
// it is; [Unwrap] finds those that are hidden better. Multicast addresses are not internal.
func IsInternal(ip net.IP) bool { return within(ip, internal) && !within(ip, public) }
