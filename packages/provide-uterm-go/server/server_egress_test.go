//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"testing"
)

func isEgressBlocked(err error) bool {
	var e *EgressBlockedError
	return errors.As(err, &e)
}

// TestConnectorTargetInjectedResolver drives AssertConnectorTargetAllowed with a
// stub resolver, covering metadata (always), private (flagged), and public.
func TestConnectorTargetInjectedResolver(t *testing.T) {
	guard := NewEgressGuard(func(_ context.Context, host string) ([]string, error) {
		switch host {
		case "metadata.example":
			return []string{"169.254.169.254"}, nil
		case "internal.example":
			return []string{"10.1.2.3"}, nil
		case "linklocal.example":
			return []string{"169.254.1.1"}, nil
		case "public.example":
			return []string{"93.184.216.34"}, nil
		case "nat64.example":
			return []string{"64:ff9b::169.254.169.254"}, nil
		}
		return nil, errors.New("nxdomain")
	}, nil)
	ctx := context.Background()

	cases := []struct {
		host         string
		blockPrivate bool
		wantBlocked  bool
	}{
		{"metadata.example", false, true},  // metadata blocked even without block_private
		{"metadata.example", true, true},   //
		{"nat64.example", false, true},     // NAT64-wrapped metadata blocked
		{"internal.example", false, false}, // private allowed by default
		{"internal.example", true, true},   // private blocked when flagged
		{"linklocal.example", true, true},  //
		{"public.example", true, false},    // public always allowed
		{"public.example", false, false},   //
	}
	for _, c := range cases {
		err := guard.AssertConnectorTargetAllowed(ctx, c.host, c.blockPrivate)
		if isEgressBlocked(err) != c.wantBlocked {
			t.Errorf("%s blockPrivate=%v: blocked=%v want %v (err=%v)",
				c.host, c.blockPrivate, isEgressBlocked(err), c.wantBlocked, err)
		}
	}
}

// TestConnectorTargetResolveFailFailsClosed covers the NXDOMAIN and empty-result
// branches (both must fail closed with EgressBlockedError, not propagate).
func TestConnectorTargetResolveFailFailsClosed(t *testing.T) {
	ctx := context.Background()
	nx := NewEgressGuard(func(context.Context, string) ([]string, error) {
		return nil, errors.New("nxdomain")
	}, nil)
	if err := nx.AssertConnectorTargetAllowed(ctx, "bad.example", false); !isEgressBlocked(err) {
		t.Fatalf("nxdomain: want EgressBlockedError, got %v", err)
	}
	empty := NewEgressGuard(func(context.Context, string) ([]string, error) {
		return nil, nil
	}, nil)
	if err := empty.AssertConnectorTargetAllowed(ctx, "empty.example", false); !isEgressBlocked(err) {
		t.Fatalf("empty resolve: want EgressBlockedError, got %v", err)
	}
}

// TestSessionEgressDerivation covers host derivation per connector type plus the
// validation branches, using literal IPs so no resolver is needed.
func TestSessionEgressDerivation(t *testing.T) {
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
		return nil, errors.New("no resolver expected")
	}, nil)
	ctx := context.Background()

	cases := []struct {
		name        string
		ctype       string
		cfg         map[string]any
		block       bool
		wantBlocked bool
	}{
		{"ssh metadata always", "ssh", map[string]any{"host": "169.254.169.254"}, false, true},
		{"ssh private allowed", "ssh", map[string]any{"host": "10.0.0.5"}, false, false},
		{"ssh private blocked", "ssh", map[string]any{"host": "10.0.0.5"}, true, true},
		{"ssh key rejected", "ssh", map[string]any{"host": "1.2.3.4", "client_key_path": "/k"}, false, true},
		{"telnet public", "telnet", map[string]any{"host": "93.184.216.34"}, true, false},
		{"ws missing url", "websocket", map[string]any{}, false, true},
		{"ws bad scheme", "websocket", map[string]any{"url": "http://1.2.3.4/"}, false, true},
		{"ws hostless", "websocket", map[string]any{"url": "ws://"}, false, true},
		{"ws metadata", "websocket", map[string]any{"url": "wss://169.254.169.254/x"}, false, true},
		{"ws public", "websocket", map[string]any{"url": "wss://93.184.216.34/x"}, true, false},
		{"shell unguarded", "shell", map[string]any{}, true, false},
		{"pty unguarded", "pty", map[string]any{"command": "/bin/bash"}, true, false},
	}
	for _, c := range cases {
		err := guard.AssertSessionEgressAllowed(ctx, c.ctype, c.cfg, c.block)
		if isEgressBlocked(err) != c.wantBlocked {
			t.Errorf("%s: blocked=%v want %v (err=%v)", c.name, isEgressBlocked(err), c.wantBlocked, err)
		}
	}
}

// TestSessionEgressNonStringHost covers the fmt.Sprintf host-coercion branch
// (a non-string, non-nil host in connector_config).
func TestSessionEgressNonStringHost(t *testing.T) {
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
		return nil, errors.New("should reach literal-IP path only")
	}, nil)
	// host given as an int-like value that stringifies to a metadata IP is not a
	// realistic literal, so use a stringifiable public IP wrapped as any.
	err := guard.AssertSessionEgressAllowed(context.Background(), "ssh",
		map[string]any{"host": anyHost("93.184.216.34")}, true)
	if err != nil {
		t.Fatalf("stringified public host should be allowed, got %v", err)
	}
}

// TestSessionEgressNonStringHostIsActuallyChecked proves the stringified value
// from the `connectorConfig["host"] != nil` branch is the value that gets
// guarded, not silently dropped: a non-string host that stringifies to a
// metadata address must be blocked. A test using only an allowed address (as
// TestSessionEgressNonStringHost does) cannot distinguish "the branch ran and
// derived targetHost" from "the branch was skipped and targetHost stayed empty
// (vacuously allowed)", since both produce err == nil.
func TestSessionEgressNonStringHostIsActuallyChecked(t *testing.T) {
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
		return nil, errors.New("should reach literal-IP path only")
	}, nil)
	err := guard.AssertSessionEgressAllowed(context.Background(), "ssh",
		map[string]any{"host": anyHost("169.254.169.254")}, false)
	if !isEgressBlocked(err) {
		t.Fatalf("a stringified metadata host must be blocked, got %v", err)
	}
}

type anyHost string

func (a anyHost) String() string { return string(a) }

// TestAssertIPAllowedInvalid covers the non-parseable literal branch.
func TestAssertIPAllowedInvalid(t *testing.T) {
	err := AssertIPAllowed("not-an-ip", false)
	if err == nil || isEgressBlocked(err) {
		t.Fatalf("want plain error for bad literal, got %v", err)
	}
}

// TestConnectorTargetNonIPResolved: a resolver answer that is not an address
// has not been cleared, whatever came with it.
func TestConnectorTargetNonIPResolved(t *testing.T) {
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
		return []string{"not-an-ip", "8.8.8.8"}, nil
	}, nil)
	if err := guard.AssertConnectorTargetAllowed(context.Background(), "weird.example", true); !isEgressBlocked(err) {
		t.Fatalf("a non-IP entry should be refused, got %v", err)
	}
}

// TestSessionEgressWebsocketPlainSchemeAllowed pins that a valid ws:// URL
// (not wss://) is not refused by the scheme guard. Every other websocket test
// case uses wss:// or a scheme that is rejected regardless of which half of
// `parsed.Scheme != "ws" && parsed.Scheme != "wss"` a mutant flips, so this is
// the one case that actually needs the "ws" comparison to be correct.
func TestSessionEgressWebsocketPlainSchemeAllowed(t *testing.T) {
	guard := NewEgressGuard(fixedResolver("93.184.216.34"), nil)
	err := guard.AssertSessionEgressAllowed(context.Background(), "websocket",
		map[string]any{"url": "ws://public.example/x"}, true)
	if err != nil {
		t.Fatalf("a plain ws:// URL to a public host must be allowed, got %v", err)
	}
}
