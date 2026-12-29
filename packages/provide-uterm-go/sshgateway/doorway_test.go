//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"encoding/json"
	"fmt"
	"net"
	"net/netip"
	"os"
	"strings"
	"testing"
)

func TestAPlaceIsOneIPv4AddressOrA64OfIPv6(t *testing.T) {
	at := netip.MustParseAddr
	d := &doorway{}
	for number := range maxWaitingPerPlace {
		if !d.come(at(fmt.Sprintf("2001:db8::%x", number))) || !d.come(at(fmt.Sprintf("192.0.2.%d", number))) || !d.come(at("198.51.100.1")) {
			t.Fatal(number)
		}
	}
	if d.come(at("2001:db8:0:0:ffff::1")) || !d.come(at("2001:db8:0:1::1")) || d.come(at("198.51.100.1")) {
		t.Error("another place")
	}
	d.loggedIn(at("2001:db8::1"))
	if !d.come(at("2001:db8::2")) {
		t.Error("somebody who logged in still waits")
	}
	d.leave(at("198.51.100.1"), true)
	if !d.come(at("198.51.100.1")) || d.come(at("198.51.100.1")) {
		t.Error("one left, and one may come")
	}
	d = &doorway{}
	if !d.come(at("::1")) {
		t.Error("no room")
	}
	if d.leave(at("::1"), true); len(d.waiting) != 0 || d.connections != 0 {
		t.Error(d.waiting, d.connections)
	}
}

func TestAThousandConnectionsAreEnough(t *testing.T) {
	d := &doorway{}
	address := func(number int) netip.Addr {
		return netip.AddrFrom4([4]byte{10, 0, byte(number / 256), byte(number % 256)})
	}
	for number := range maxConnections {
		if !d.come(address(number)) {
			t.Fatal(number)
		}
		d.loggedIn(address(number))
	}
	if d.come(address(maxConnections)) {
		t.Error("one too many")
	}
	d.leave(address(0), false)
	if !d.come(address(maxConnections)) || d.come(address(maxConnections)) {
		t.Error("one left, and one may come")
	}
}

func TestAnAddressHasTheOneFormThatAPassTakes(t *testing.T) {
	for peer, address := range map[string]string{
		"192.0.2.7:5": "192.0.2.7", "[::ffff:192.0.2.7]:5": "192.0.2.7", "[fe80::1%en0]:5": "fe80::1", "[2001:DB8:0::1]:5": "2001:db8::1",
	} {
		if got := addressOf(net.TCPAddrFromAddrPort(netip.MustParseAddrPort(peer))).String(); got != address {
			t.Errorf("%s: %s", peer, got)
		}
	}
}

func TestGatewayLoginLimitsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/gatewaylogin_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	type size struct{ Columns, Rows uint32 }
	var corpus struct {
		Terminals []struct {
			size
			Taken    size
			Scrolled int
		}
		Timing []struct {
			First     int
			LateName  string `json:"late_name"`
			LateValue string `json:"late_value"`
			Accepted  bool
			Next      int
		} `json:"environment_timing"`
		Environments []struct {
			Name      string
			Variables []struct {
				Name       string
				ValueBytes int `json:"value_bytes"`
			}
			Taken int
			Ends  bool
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Terminals) == 0 || len(corpus.Environments) == 0 {
		t.Fatal("the corpus has no rows")
	}
	if len(corpus.Timing) != 1 {
		t.Fatal("missing environment timing case")
	}
	for _, row := range corpus.Timing {
		f := newFront(t, nil)
		client := f.in(t, "", newKey(t))
		first := withStartupVariables(t, client, row.First)
		if err := first.Setenv(row.LateName, row.LateValue); (err == nil) != row.Accepted {
			t.Fatalf("late environment result: %v", err)
		}
		withStartupVariables(t, client, row.Next).shows(t, asked)
		first.shows(t, asked)
	}
	for _, row := range corpus.Terminals {
		columns, rows := window(row.Columns, row.Rows)
		if columns != int(row.Taken.Columns) || rows != int(row.Taken.Rows) {
			t.Errorf("%+v: %d %d", row, columns, rows)
		}
		first := (&view{terminal: &terminal{rows: func() int { return rows }}}).snapshot(nil)
		if strings.Count(first, "\r\n") != row.Scrolled {
			t.Errorf("%+v: %d", row, strings.Count(first, "\r\n"))
		}
	}
	for _, row := range corpus.Environments {
		var sent allowance
		taken, ends := 0, false
		for _, one := range row.Variables {
			if !sent.take(one.Name, strings.Repeat("x", one.ValueBytes)) {
				ends = true
				break
			}
			taken++
		}
		if taken != row.Taken || ends != row.Ends {
			t.Errorf("%s: %d %v", row.Name, taken, ends)
		}
	}
}
