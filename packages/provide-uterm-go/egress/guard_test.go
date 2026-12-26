//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/url"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// corpus decodes one section of a corpus recorded from the reference beside the
// TypeScript port, which must not be empty.
func corpus(t *testing.T, name, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, name+"_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var sections map[string]json.RawMessage
	if err := json.Unmarshal(raw, &sections); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(sections[section], into); err != nil {
		t.Fatalf("%s § %s: %v", name, section, err)
	}
	if v := reflect.ValueOf(into).Elem(); v.Kind() == reflect.Slice && v.Len() == 0 {
		t.Fatalf("%s § %s has no rows", name, section)
	}
}

// answering resolves every name to addresses.
func answering(addresses ...string) Resolver {
	return func(context.Context, string) ([]string, error) { return addresses, nil }
}

func isBlocked(err error) bool {
	var blocked *BlockedError
	return errors.As(err, &blocked)
}

// TestWebhookTargetCorpus replays egress_golden.json: a URL that names no host
// is refused, and so is a name that resolves to a metadata address or to none.
func TestWebhookTargetCorpus(t *testing.T) {
	var rows []struct {
		Name    string
		URL     string
		Blocked *string
	}
	corpus(t, "egress", "webhooks", &rows)
	guard := NewGuard(func(_ context.Context, host string) ([]string, error) {
		switch host {
		case "metadata.example":
			return []string{"169.254.169.254"}, nil
		case "empty.example":
			return nil, nil
		case "broken.example":
			return nil, errors.New("resolution failed")
		}
		return []string{"93.184.216.34"}, nil
	}, nil)
	for _, row := range rows {
		want, got := "", ""
		if row.Blocked != nil {
			want = strings.ReplaceAll(*row.Blocked, "'", `"`)
		}
		if _, err := guard.WebhookRoute(context.Background(), row.URL); err != nil {
			got = err.Error()
		}
		if got != want {
			t.Errorf("%s: %q, want %q", row.Name, got, want)
		}
	}
}

// TestWebhookZoneIDCorpus replays security_connectors_golden.json: a zone id
// names an interface to leave by, not a different destination, whether it
// arrives in the URL or from the resolver.
func TestWebhookZoneIDCorpus(t *testing.T) {
	var rows []struct {
		Address           string
		PermissiveBlocked bool `json:"permissive_blocked"`
	}
	corpus(t, "security_connectors", "egress_zone_ids", &rows)
	for _, row := range rows {
		unasked := NewGuard(func(context.Context, string) ([]string, error) {
			return nil, errors.New("a literal was resolved")
		}, nil)
		target := (&url.URL{Scheme: "https", Host: "[" + row.Address + "]", Path: "/"}).String()
		if _, err := unasked.WebhookRoute(context.Background(), target); isBlocked(err) != row.PermissiveBlocked {
			t.Errorf("%s: %v", target, err)
		}
		if _, err := NewGuard(answering(row.Address), nil).WebhookRoute(context.Background(), "https://x.test/"); isBlocked(err) != row.PermissiveBlocked {
			t.Errorf("%s from the resolver: %v", row.Address, err)
		}
	}
}

// A URL that does not parse has not been cleared, and nor has a name whose
// answer holds something that is not an address, whatever came with it.
func TestWebhookTargetThatCannotBeJudgedIsRefused(t *testing.T) {
	guard := NewGuard(answering("93.184.216.34", "not-an-ip"), nil)
	for _, target := range []string{
		"http://a b/", "http://[::1", "http://169.254.169.254/%zz", "http://169.254.169.254\n/", "https://weird.example/x",
	} {
		if route, err := guard.WebhookRoute(context.Background(), target); !isBlocked(err) || len(route.Addresses) != 0 {
			t.Errorf("%q: %v %v", target, route, err)
		}
	}
}

// TestDNSTimeoutCorpus: a resolver that never answers, and does not listen
// either, holds the guard for the recorded time and no longer.
func TestDNSTimeoutCorpus(t *testing.T) {
	var recorded struct {
		OperatorGuardS float64 `json:"operator_guard_s"`
	}
	corpus(t, "security_connectors", "webhook_dns_timeouts", &recorded)
	release := make(chan struct{})
	defer close(release)
	guard := NewGuard(func(context.Context, string) ([]string, error) {
		<-release
		return []string{"93.184.216.34"}, nil
	}, nil)
	if got := guard.ResolveTimeout.Seconds(); got != recorded.OperatorGuardS {
		t.Errorf("a resolution may take %vs, want %vs", got, recorded.OperatorGuardS)
	}
	guard.ResolveTimeout = 10 * time.Millisecond
	if _, err := guard.WebhookRoute(context.Background(), "https://stuck.example/x"); !isBlocked(err) {
		t.Errorf("a name nobody resolved was cleared: %v", err)
	}
}

// An answer is reused until it is dnsTTLS old, and one that failed is not.
func TestWebhookDNSCache(t *testing.T) {
	calls, now := 0, 1000.0
	failing := true
	guard := NewGuard(func(context.Context, string) ([]string, error) {
		calls++
		if failing {
			return nil, errors.New("servfail")
		}
		return []string{"93.184.216.34"}, nil
	}, func() float64 { return now })
	ask := func(wantCalls int, wantBlocked bool) {
		t.Helper()
		if _, err := guard.WebhookRoute(context.Background(), "https://host.example/x"); isBlocked(err) != wantBlocked {
			t.Errorf("blocked = %v: %v", !wantBlocked, err)
		}
		if calls != wantCalls {
			t.Errorf("the resolver was asked %d times, want %d", calls, wantCalls)
		}
	}
	ask(1, true)
	failing = false
	ask(2, false)
	now += dnsTTLS - 1
	ask(2, false)
	now++
	ask(3, false)
}

func TestGuardDefaults(t *testing.T) {
	g := NewGuard(nil, nil)
	if _, err := g.WebhookRoute(context.Background(), "http://localhost:9/hook"); err != nil {
		t.Errorf("the system's resolver did not find localhost: %v", err)
	}
	if skew := time.Since(time.UnixMilli(int64(g.now() * 1e3))).Abs(); skew > time.Minute {
		t.Errorf("the default clock is off by %v", skew)
	}
}

func TestUnwrap(t *testing.T) {
	for in, want := range map[string]string{
		"10.0.0.1":               "10.0.0.1",
		"::ffff:169.254.169.254": "169.254.169.254",
		"2002:a9fe:a9fe::":       "169.254.169.254",
		"2003:a9fe:a9fe::":       "2003:a9fe:a9fe::",
		"2102:a9fe:a9fe::":       "2102:a9fe:a9fe::",
		"64:ff9b::808:808":       "8.8.8.8",
		"64:ff9b:1::808:808":     "64:ff9b:1::808:808",
		"::5.6.7.8":              "5.6.7.8",
		"::2":                    "0.0.0.2",
		"::":                     "::",
		"::1":                    "::1",
		"2606:4700:4700::1111":   "2606:4700:4700::1111",
		"0:0:0:0:0:1:a9fe:a9fe":  "::1:a9fe:a9fe",
	} {
		if got := Unwrap(net.ParseIP(in)).String(); got != want {
			t.Errorf("%s: %s, want %s", in, got, want)
		}
	}
	if odd := (net.IP{1, 2, 3}); !reflect.DeepEqual(Unwrap(odd), odd) {
		t.Error("an address of no known length was read as one")
	}
}
