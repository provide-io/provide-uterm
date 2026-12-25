//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"encoding/json"
	"errors"
	"net/url"
	"os"
	"testing"
)

// TestWebhookZoneIDCorpus replays security_connectors_golden.json: a zone id
// names an interface to leave by, not a different destination, whether it
// arrives in the URL or from the resolver.
func TestWebhookZoneIDCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_connectors_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Address           string `json:"address"`
			PermissiveBlocked bool   `json:"permissive_blocked"`
		} `json:"egress_zone_ids"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Rows {
		noResolver := func(context.Context, string) ([]string, error) { return nil, errors.New("a literal was resolved") }
		target := (&url.URL{Scheme: "https", Host: "[" + row.Address + "]", Path: "/"}).String()
		if got := AssertWebhookTargetAllowed(context.Background(), target, noResolver) != nil; got != row.PermissiveBlocked {
			t.Errorf("%s: blocked = %v", target, got)
		}
		resolver := func(context.Context, string) ([]string, error) { return []string{row.Address}, nil }
		if got := AssertWebhookTargetAllowed(context.Background(), "https://x.test/", resolver) != nil; got != row.PermissiveBlocked {
			t.Errorf("%s from the resolver: blocked = %v", row.Address, got)
		}
	}
}

// TestWebhookTargetThatCannotBeJudgedIsRefused: neither a URL that does not
// parse nor a resolver answer that is not an address has been cleared.
func TestWebhookTargetThatCannotBeJudgedIsRefused(t *testing.T) {
	var blocked *EgressBlockedError
	for _, target := range []string{"http://a b/", "http://[::1", "http://169.254.169.254/%zz", "http://169.254.169.254\n/"} {
		if err := AssertWebhookTargetAllowed(context.Background(), target, nil); !errors.As(err, &blocked) {
			t.Errorf("%q: %v", target, err)
		}
	}
	weird := func(context.Context, string) ([]string, error) { return []string{"not-an-ip"}, nil }
	if err := AssertWebhookTargetAllowed(context.Background(), "https://host.example/x", weird); !errors.As(err, &blocked) {
		t.Errorf("an unreadable address was allowed: %v", err)
	}
}
