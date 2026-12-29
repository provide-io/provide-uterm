//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"encoding/json"
	"errors"
	"net/url"
	"os"
	"strings"
	"testing"
)

// TestShownURLCorpus replays ws_transport_golden.json: a connection that fails
// says where to and repeats no credential of the URL, nor does its cause.
func TestShownURLCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/ws_transport_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct{ Name, URL, Message string } `json:"shown_urls"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("shown_urls: %d rows, %v", len(corpus.Rows), err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel() // nothing is dialed
	for _, row := range corpus.Rows {
		err := NewWebSocketTransport().Connect(ctx, "", 0, ConnectOptions{WS: WSOptions{URL: row.URL}})
		if err == nil {
			t.Fatalf("%s: connected", row.Name)
		}
		// Go's errors begin in lower case and end in their cause.
		want := "f" + strings.TrimPrefix(row.Message, "F") + ": "
		if !strings.HasPrefix(err.Error(), want) || strings.Contains(err.Error(), "hunter") {
			t.Errorf("%s: %v, want %s", row.Name, err, want)
		}
		if quoting := (*url.Error)(nil); errors.As(err, &quoting) {
			t.Errorf("%s: the cause quotes %s", row.Name, quoting.URL)
		}
	}
}

// A URL that no WebSocket has is refused in words that repeat none of it either.
func TestAnotherSchemeIsRefusedWithoutItsCredentials(t *testing.T) {
	const target = "ftp://ada:hunter2@h.example/ws?token=hunter2" // pragma: allowlist secret
	err := NewWebSocketTransport().Connect(context.Background(), "", 0, ConnectOptions{WS: WSOptions{URL: target}})
	if err == nil || !strings.HasPrefix(err.Error(), "failed to connect to ftp://h.example/ws: ") ||
		strings.Contains(err.Error(), "hunter2") {
		t.Error(err)
	}
}
