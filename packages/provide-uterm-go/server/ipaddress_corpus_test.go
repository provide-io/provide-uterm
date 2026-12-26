//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"net"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestAddressesCorpus replays ipaddress_golden: which text is an address, and which of them
// a request of the server's may not go to.
func TestAddressesCorpus(t *testing.T) {
	var corpus struct {
		Addresses []struct {
			Input                                 string
			Valid, Loopback, Unspecified, Private bool
			Multicast, Reserved                   bool
			LinkLocal                             bool `json:"link_local"`
			Version                               int
			Packed                                []int
		}
		Networks []struct {
			Name, Network, Normalized string
			Members                   []struct {
				Address  string
				Contains bool
			}
		}
	}
	sharedcorpus.Read(t, "ipaddress", &corpus)
	if len(corpus.Addresses) == 0 || len(corpus.Networks) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Addresses {
		ip := egress.ParseIP(row.Input)
		if (ip != nil) != row.Valid {
			t.Errorf("%q is %v", row.Input, ip)
			continue
		}
		if ip == nil {
			continue
		}
		var packed []byte
		for _, value := range row.Packed {
			packed = append(packed, byte(value))
		}
		if !bytes.Equal(ip[len(ip)-len(packed):], packed) {
			t.Errorf("%q is %v, want %v", row.Input, ip, packed)
		}
		if ip.IsLoopback() != row.Loopback || ip.IsUnspecified() != row.Unspecified {
			t.Errorf("%q: loopback %t, unspecified %t", row.Input, ip.IsLoopback(), ip.IsUnspecified())
		}
		// An address with another in it is judged by that one; egress_golden has those.
		if !egress.Unwrap(ip).Equal(ip) || egress.IsMetadata(ip) || row.Loopback {
			continue
		}
		refused := row.Private || row.LinkLocal || row.Multicast || row.Reserved || row.Unspecified
		if _, allowed := webhookAddressAllowed(ip, true); allowed == refused {
			t.Errorf("%q: allowed %t", row.Input, allowed)
		}
	}
	for _, row := range corpus.Networks {
		_, network, err := net.ParseCIDR(row.Network)
		if err != nil || network.String() != row.Normalized {
			t.Fatalf("%s: %v, %v", row.Name, network, err)
		}
		for _, member := range row.Members {
			if got := network.Contains(egress.ParseIP(member.Address)); got != member.Contains {
				t.Errorf("%s, %s: %t", row.Name, member.Address, got)
			}
		}
	}
}
