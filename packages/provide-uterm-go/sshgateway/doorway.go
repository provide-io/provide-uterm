//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"net"
	"net/netip"
	"sync"
)

const (
	maxWaitingPerPlace = 10
	maxConnections     = 1_000

	// maxColumns and maxRows are the most that a terminal is taken to have. Its client
	// may say any number of 32 bits, and what it is shown can be as long as it is high.
	maxColumns = 1_000
	maxRows    = 1_000

	// What a connection may send of its environment, in all its shells together: so many
	// variables, and so many bytes of names and values. Each shell sets its variables before starting.
	maxVariables        = 32
	maxEnvironmentBytes = 1024
)

// doorway counts who is at the gateway.
type doorway struct {
	mu          sync.Mutex
	waiting     map[netip.Prefix]int // not logged in yet
	connections int
}

// placeOf is where an address is: one IPv4 address, but a whole /64 of IPv6.
func placeOf(address netip.Addr) netip.Prefix {
	bits := 64
	if address.Is4() {
		bits = 32
	}
	place, _ := address.Prefix(bits) // which both kinds have
	return place
}

// come reports whether there is room for one more connection from address.
func (d *doorway) come(address netip.Addr) bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	place := placeOf(address)
	if d.connections >= maxConnections || d.waiting[place] >= maxWaitingPerPlace {
		return false
	}
	d.connections++
	if d.waiting == nil {
		d.waiting = map[netip.Prefix]int{}
	}
	d.waiting[place]++
	return true
}

func (d *doorway) loggedIn(address netip.Addr) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.stopWaiting(address)
}

func (d *doorway) stopWaiting(address netip.Addr) {
	place := placeOf(address)
	d.waiting[place]--
	if d.waiting[place] == 0 {
		delete(d.waiting, place)
	}
}

func (d *doorway) leave(address netip.Addr, waiting bool) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.connections--
	if waiting {
		d.stopWaiting(address)
	}
}

// addressOf is the address of a peer in the one form a pass takes: no zone, no mapped
// IPv4. A peer without one is nowhere.
func addressOf(peer net.Addr) netip.Addr {
	at, _ := netip.ParseAddrPort(peer.String())
	return at.Addr().WithZone("").Unmap()
}

// allowance is what a connection has sent of its environment.
type allowance struct{ variables, bytes int }

// take reports whether one more variable is taken. One that was sent before counts again.
func (a *allowance) take(name, value string) bool {
	a.variables++
	a.bytes += len(name) + len(value)
	return a.variables <= maxVariables && a.bytes <= maxEnvironmentBytes
}

// window is a terminal's size as it is taken.
func window(columns, rows uint32) (int, int) {
	return int(min(columns, maxColumns)), int(min(rows, maxRows))
}
