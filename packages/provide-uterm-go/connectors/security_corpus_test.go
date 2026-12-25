//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"encoding/json"
	"os"
	"slices"
	"strings"
	"testing"

	"golang.org/x/crypto/ssh"
)

type connectorConfigCase struct {
	Name       string
	Config     map[string]any
	Error      *string
	Analysis   string
	ClientKeys []string `json:"client_keys"`
}

// configCases decodes the config_cases of a connector corpus, recorded from
// the reference connectors beside the TypeScript port.
func configCases(t *testing.T, name string) []connectorConfigCase {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/" + name)
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Cases []connectorConfigCase `json:"config_cases"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Cases) == 0 {
		t.Fatalf("%s has no config_cases", name)
	}
	return corpus.Cases
}

// shownEndpoint is what an analysis says the session is connected to. The
// reference names it "url:" where this port says "upstream:".
func shownEndpoint(analysis string) string {
	for _, line := range strings.Split(analysis, "\n") {
		for _, label := range []string{"upstream: ", "url: "} {
			if shown, ok := strings.CutPrefix(line, label); ok {
				return shown
			}
		}
	}
	return ""
}

// TestSSHConfigCorpus: a key is taken only as material, and the host check is
// skipped only on the boolean true and only when there is no known_hosts file.
func TestSSHConfigCorpus(t *testing.T) {
	for _, row := range configCases(t, "sshconnector_golden.json") {
		_, err := newSSH("sess-1", "Demo Session", row.Config)
		if row.Error != nil {
			if err == nil {
				t.Errorf("%s: built, want %q", row.Name, *row.Error)
			} else if strings.Contains(*row.Error, "client_key") && err.Error() != *row.Error {
				t.Errorf("%s: %q, want %q", row.Name, err, *row.Error)
			}
			continue
		}
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		opts, err := sshOptions("sess-1", row.Config)
		if err != nil {
			t.Fatal(err)
		}
		fingerprints := []string{}
		for _, signer := range opts.Signers {
			fingerprints = append(fingerprints, ssh.FingerprintSHA256(signer.PublicKey()))
		}
		if !slices.Equal(fingerprints, row.ClientKeys) {
			t.Errorf("%s: keys %v, want %v", row.Name, fingerprints, row.ClientKeys)
		}
		if checked := row.Config["known_hosts"] != nil; opts.InsecureSkipHostKeyVerify == checked {
			t.Errorf("%s: skips the host check = %v", row.Name, opts.InsecureSkipHostKeyVerify)
		}
	}
	// int() takes a port written as a string of digits.
	c, err := newSSH("s", "S", map[string]any{"known_hosts": "/k", "port": "2222"})
	if err != nil || shownEndpoint(c.Analysis()) != "ssh://guest@127.0.0.1:2222" {
		t.Errorf("a port in digits: %v", err)
	}
}

// TestWebSocketConfigCorpus: the endpoint is shown without its credentials.
func TestWebSocketConfigCorpus(t *testing.T) {
	for _, row := range configCases(t, "wsconnector_golden.json") {
		c, err := newWebSocket("sess-1", "Demo Session", row.Config)
		if (err != nil) != (row.Error != nil) {
			t.Errorf("%s: error %v", row.Name, err)
			continue
		}
		if err != nil {
			continue
		}
		if got, want := shownEndpoint(c.Analysis()), shownEndpoint(row.Analysis); got != want {
			t.Errorf("%s: shows %q, want %q", row.Name, got, want)
		}
	}
	// A URL that does not parse is refused without repeating it.
	_, err := newWebSocket("s", "S", map[string]any{"url": "wss://ada:hunter2@feed.example/%zz?token=x"}) // pragma: allowlist secret
	if err == nil || strings.Contains(err.Error(), "hunter2") || strings.Contains(err.Error(), "token") {
		t.Errorf("unparseable url: %v", err)
	}
}
