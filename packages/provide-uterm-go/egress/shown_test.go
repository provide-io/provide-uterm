//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package egress

import (
	"context"
	"errors"
	"fmt"
	"net/url"
	"strings"
	"testing"
	"time"
)

// TestShownURLCorpus replays security_requests_golden.json: how a URL appears
// in a log, an error or a listing.
func TestShownURLCorpus(t *testing.T) {
	var rows []struct{ URL, Shown string }
	corpus(t, "security_requests", "shown_urls", &rows)
	for _, row := range rows {
		if got := DisplayURL(row.URL); got != row.Shown {
			t.Errorf("DisplayURL(%q) = %q, want %q", row.URL, got, row.Shown)
		}
	}
}

func TestErrorTextQuotesNoURL(t *testing.T) {
	unreadable := &url.Error{Op: "parse", URL: "https://h.example:hunter2/", Err: errors.New("invalid port: hunter2")}
	refused := &url.Error{Op: "Post", URL: "https://hunter2@h.example/", Err: errors.New("connection refused")}
	for want, err := range map[string]error{
		"invalid URL":               unreadable,
		"dialling: invalid URL":     fmt.Errorf("dialling: %w", unreadable),
		"connection refused":        refused,
		"relay: connection refused": fmt.Errorf("relay: %w", refused),
		"status 500":                errors.New("status 500"),
	} {
		if got := ErrorText(err); got != want {
			t.Errorf("ErrorText(%v) = %q, want %q", err, got, want)
		}
	}
}

// Whatever is wrong with an operator's webhook, saying so repeats no credential.
func TestARefusedWebhookIsNamedWithoutItsCredentials(t *testing.T) {
	const credentials = "user:hunter2@"
	for target, resolver := range map[string]Resolver{
		"https://" + credentials + "h.example/?hunter2": answering(MetadataHost, "169.254.169.254"),
		"https://" + credentials + "169.254.169.254/":   answering(),
		"https://" + credentials + "gone.example/":      answering(),
		"https://" + credentials + "/":                  answering(),
		"https://" + credentials + "[::1/":              answering(),
	} {
		_, err := NewGuard(resolver, nil).WebhookRoute(context.Background(), target)
		if !isBlocked(err) || !strings.Contains(err.Error(), `"`+DisplayURL(target)+`"`) || strings.Contains(err.Error(), "hunter2") {
			t.Errorf("%s: %v", target, err)
		}
	}
	req := get(context.Background(), t, "https://"+credentials+"169.254.169.254/")
	if _, err := NewGuard(nil, nil).WebhookClient(1).Do(req); !isBlocked(err) || strings.Contains(err.Error(), "hunter2") {
		t.Errorf("Do: %v", err)
	}
}

// Nor does a request that a proxy with a password does not take.
func TestAnUnreachableProxyIsNotQuoted(t *testing.T) {
	for _, address := range []string{"127.0.0.1:1", "169.254.169.254:80"} {
		proxy, err := url.Parse("http://user:hunter2@" + address)
		if err != nil {
			t.Fatal(err)
		}
		guard := NewGuard(nil, nil)
		guard.Proxy = proxy
		_, err = guard.WebhookClient(time.Second).Do(get(context.Background(), t, "https://h.example/"))
		if err == nil || strings.Contains(err.Error(), "hunter2") {
			t.Errorf("%s: %v", address, err)
		}
	}
}
