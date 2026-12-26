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

// TestConfigurationsAreTakenAsTheReferenceTakesThem replays § config_cases of the
// connectors that dial: what each of them says of itself, or why there is none.
func TestConfigurationsAreTakenAsTheReferenceTakesThem(t *testing.T) {
	for kind, file := range map[string]string{"telnet": "telnetconnector", "ssh": "sshconnector", "websocket": "wsconnector"} {
		for _, row := range configCases(t, file+"_golden.json") {
			c, err := Build("sess-1", "Demo Session", kind, row.Config)
			if row.Error != nil {
				if err == nil || err.Error() != *row.Error {
					t.Errorf("%s, %s: %v, want %q", kind, row.Name, err, *row.Error)
				}
				continue
			}
			if err != nil {
				t.Errorf("%s, %s: %v", kind, row.Name, err)
			} else if got := c.Analysis(); got != row.Analysis {
				t.Errorf("%s, %s: %q, want %q", kind, row.Name, got, row.Analysis)
			}
		}
	}
}

// TestSSHConfigCorpus: a key is taken only as material, and the host check is
// skipped only on the boolean true and only when there is no known_hosts file.
func TestSSHConfigCorpus(t *testing.T) {
	for _, row := range configCases(t, "sshconnector_golden.json") {
		_, err := newSSH("sess-1", "Demo Session", row.Config)
		if row.Error != nil {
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
}

func TestAURLThatCannotBeReadIsNotRepeated(t *testing.T) {
	_, err := newWebSocket("s", "S", map[string]any{"url": "wss://ada:hunter2@feed.example/%zz?token=x"}) // pragma: allowlist secret
	if err == nil || strings.Contains(err.Error(), "hunter2") || strings.Contains(err.Error(), "token") {
		t.Errorf("unparseable url: %v", err)
	}
}
