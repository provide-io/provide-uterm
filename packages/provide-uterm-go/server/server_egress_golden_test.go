//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// egressGolden mirrors testdata/egress_golden.json, produced by the real Python
// guard (provide.uterm.server.egress) via gen_egress_golden.py. This test is
// the differential parity gate: the Go classifier must reproduce every Python
// verdict, so drift in either implementation fails here.
type egressGolden struct {
	IPs []struct {
		IP                   string `json:"ip"`
		BlockedDefault       bool   `json:"blocked_default"`
		BlockedDefaultReason string `json:"blocked_default_reason"`
		BlockedPrivate       bool   `json:"blocked_private"`
		BlockedPrivateReason string `json:"blocked_private_reason"`
	} `json:"ips"`
	Webhooks []struct {
		URL     string `json:"url"`
		Blocked bool   `json:"blocked"`
	} `json:"webhooks"`
}

func loadEgressGolden(t *testing.T) egressGolden {
	t.Helper()
	raw, err := os.ReadFile("testdata/egress_golden.json")
	if err != nil {
		t.Fatalf("read golden: %v", err)
	}
	var g egressGolden
	if err := json.Unmarshal(raw, &g); err != nil {
		t.Fatalf("parse golden: %v", err)
	}
	if len(g.IPs) == 0 || len(g.Webhooks) == 0 {
		t.Fatal("golden is empty")
	}
	return g
}

// blockVerdict runs AssertIPAllowed and returns (blocked, reason) in the
// golden's vocabulary ("metadata" / "private" / "").
func blockVerdict(ip string, blockPrivate bool) (bool, string) {
	err := AssertIPAllowed(ip, blockPrivate)
	if err == nil {
		return false, ""
	}
	if strings.Contains(err.Error(), "metadata") {
		return true, "metadata"
	}
	return true, "private"
}

func TestEgressIPClassificationParity(t *testing.T) {
	g := loadEgressGolden(t)
	for _, row := range g.IPs {
		blocked, reason := blockVerdict(row.IP, false)
		if blocked != row.BlockedDefault || reason != row.BlockedDefaultReason {
			t.Errorf("%s block_private=false: got (%v,%q) want (%v,%q)",
				row.IP, blocked, reason, row.BlockedDefault, row.BlockedDefaultReason)
		}
		blocked, reason = blockVerdict(row.IP, true)
		if blocked != row.BlockedPrivate || reason != row.BlockedPrivateReason {
			t.Errorf("%s block_private=true: got (%v,%q) want (%v,%q)",
				row.IP, blocked, reason, row.BlockedPrivate, row.BlockedPrivateReason)
		}
	}
}

func TestEgressWebhookParity(t *testing.T) {
	g := loadEgressGolden(t)
	// Every golden webhook target is a literal-IP host or malformed URL, so the
	// resolver must never fire; a call means the Go path diverged from Python.
	guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
		t.Fatal("resolver called for a literal-IP webhook target")
		return nil, nil
	}, nil)
	for _, row := range g.Webhooks {
		err := guard.AssertWebhookTargetAllowed(context.Background(), row.URL)
		if (err != nil) != row.Blocked {
			t.Errorf("webhook %q: blocked=%v want %v (err=%v)", row.URL, err != nil, row.Blocked, err)
		}
	}
}

// securityConnectorsCorpus decodes one section of security_connectors_golden.json,
// recorded from the reference beside the TypeScript port.
func securityConnectorsCorpus(t *testing.T, section string, into any) {
	t.Helper()
	decodeCorpus(t, "security_connectors", section, into)
}

// decodeCorpus decodes one section of a corpus recorded beside the TypeScript
// port, which must not be empty.
func decodeCorpus(t *testing.T, name, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/" + name + "_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], into); err != nil {
		t.Fatalf("%s § %s: %v", name, section, err)
	}
	if v := reflect.ValueOf(into).Elem(); v.Kind() == reflect.Slice && v.Len() == 0 {
		t.Fatalf("%s § %s has no rows", name, section)
	}
}

// TestWebhookTargetCorpus replays egress_golden.json: a URL that names no host
// is refused, and so is a name that resolves to a metadata address or to none.
func TestWebhookTargetCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		URL     string
		Blocked *string
	}
	decodeCorpus(t, "egress", "webhooks", &rows)
	resolver := func(_ context.Context, host string) ([]string, error) {
		switch host {
		case "metadata.example":
			return []string{"169.254.169.254"}, nil
		case "empty.example":
			return nil, nil
		case "broken.example":
			return nil, errors.New("resolution failed")
		}
		return []string{"93.184.216.34"}, nil
	}
	for _, row := range rows {
		want := ""
		if row.Blocked != nil {
			want = strings.ReplaceAll(*row.Blocked, "'", `"`)
		}
		for guard, err := range map[string]error{
			"server": NewEgressGuard(resolver, nil).AssertWebhookTargetAllowed(context.Background(), row.URL),
			"auth":   serverauth.AssertWebhookTargetAllowed(context.Background(), row.URL, resolver),
		} {
			got := ""
			if err != nil {
				got = err.Error()
			}
			if got != want {
				t.Errorf("%s, %s: %q, want %q", guard, row.Name, got, want)
			}
		}
	}
}

// TestEgressZoneIDParity replays security_connectors_golden.json (generated
// beside the TypeScript port) through every guard: a zone id is never part of
// the address a deny list judges.
func TestEgressZoneIDParity(t *testing.T) {
	var rows []struct {
		Address           string `json:"address"`
		PermissiveBlocked bool   `json:"permissive_blocked"`
		StrictBlocked     bool   `json:"strict_blocked"`
	}
	securityConnectorsCorpus(t, "egress_zone_ids", &rows)
	ctx := context.Background()
	for _, row := range rows {
		guard := NewEgressGuard(func(context.Context, string) ([]string, error) {
			return []string{row.Address}, nil
		}, nil)
		for _, blockPrivate := range []bool{false, true} {
			want := row.PermissiveBlocked
			if blockPrivate {
				want = row.StrictBlocked
			}
			for guardName, err := range map[string]error{
				"peer":               AssertIPAllowed(row.Address, blockPrivate),
				"connector literal":  guard.AssertConnectorTargetAllowed(ctx, row.Address, blockPrivate),
				"connector resolved": guard.AssertConnectorTargetAllowed(ctx, "x.test", blockPrivate),
			} {
				if isEgressBlocked(err) != want || (err != nil && !want) {
					t.Errorf("%s, %s, block_private=%v: %v", row.Address, guardName, blockPrivate, err)
				}
			}
		}
		if err := guard.AssertWebhookTargetAllowed(ctx, "https://x.test/"); isEgressBlocked(err) != row.PermissiveBlocked {
			t.Errorf("%s, webhook: %v", row.Address, err)
		}
		if _, _, err := guard.CheckWebhookDestination(ctx, "https://x.test/", false); isEgressBlocked(err) != row.StrictBlocked {
			t.Errorf("%s, event webhook: %v", row.Address, err)
		}
	}
}
