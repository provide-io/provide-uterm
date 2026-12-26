//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import "testing"

// The edges of the reference's networks, and of the exceptions inside of them.
func TestIsInternal(t *testing.T) {
	for text, want := range map[string]bool{
		"0.0.0.0": true, "0.255.255.255": true, "1.0.0.0": false, "10.0.0.1": true, "127.0.0.1": true,
		"169.254.1.1": true, "172.31.255.255": true, "172.32.0.0": false, "192.168.0.1": true,
		"192.0.0.8": true, "192.0.0.9": false, "192.0.0.10": false, "192.0.0.11": true, "192.0.0.255": true,
		"192.0.2.1": true, "198.19.255.255": true, "198.51.100.1": true, "203.0.113.1": true,
		"224.0.0.1": false, "240.0.0.0": true, "255.255.255.255": true, "100.64.0.1": false, "8.8.8.8": false,
		"::": true, "::1": true, "::1%lo0": true, "::ffff:8.8.8.8": false, "::ffff:10.0.0.1": true,
		"::ffff:192.0.0.9": false, "64:ff9b::808:808": true, "2001::1": true, "2001:1::1": false,
		"2001:1::2": false, "2001:1::3": true, "2001:3::": false, "2001:4:112::": false, "2001:4:113::": true,
		"2001:20::": false, "2001:2f:ffff::": false, "2001:3f:ffff::": false, "2001:40::": true,
		"2001:200::": false, "2001:db8::1": true, "2002::": true, "2606:4700:4700::1111": false, "3fff::": true,
		"3fff:1000::": false, "4000::": true, "fbff::1": true, "fc00::1": true, "fe80::1%en0": true,
		"fec0::1": false, "ff02::1": false,
	} {
		if got := IsInternal(ParseIP(text)); got != want {
			t.Errorf("%s: %t", text, got)
		}
	}
}

func TestNetworksAreWrittenRight(t *testing.T) {
	defer func() {
		if recover() == nil {
			t.Error("taken")
		}
	}()
	networks("not a network")
}
