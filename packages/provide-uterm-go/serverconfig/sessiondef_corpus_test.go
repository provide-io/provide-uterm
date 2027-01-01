//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestSessionDefinitionCorpus replays sessiondef_golden: what a [[sessions]] entry may say,
// and what becomes of what it does not.
func TestSessionDefinitionCorpus(t *testing.T) {
	type entry struct {
		Name             string
		Kwargs, Accepted map[string]any
		Errors           []schemaRefusal
	}
	var corpus struct {
		Builtin    []string `json:"builtin_connector_types"`
		Cases      []entry
		Registered []entry `json:"registered_cases"`
	}
	sharedcorpus.Read(t, "sessiondef", &corpus)
	builtin := []string{}
	for name := range ServerBuiltinConnectorTypes {
		builtin = append(builtin, name)
	}
	slices.Sort(builtin)
	sharedcorpus.Same(t, "builtin_connector_types", builtin, corpus.Builtin)

	for _, row := range append(corpus.Cases, corpus.Registered...) {
		if kind := row.Accepted["connector_type"]; kind == "carrier-pigeon" || kind == "recorded-fake" {
			continue // the reference takes any type until the first is registered; here all of them always are
		}
		cfg, err := ConfigFromMapping(map[string]any{"sessions": []any{row.Kwargs}})
		if len(row.Errors) == 0 {
			if err != nil {
				t.Errorf("%s: %v", row.Name, err)
				continue
			}
			read, err := asDocument(cfg)
			if err != nil {
				t.Fatal(err)
			}
			session := read["sessions"].([]any)[0].(map[string]any)
			delete(session, "created_at") // now, and not in the corpus
			sharedcorpus.Same(t, row.Name, session, row.Accepted)
			continue
		}
		// With more than one, which is told first is not the same.
		want := []string{}
		for _, refusal := range row.Errors {
			said, types, lists := strings.Cut(refusal.asToldHere("sessions[0]"), " — must be one of [")
			if lists && !strings.HasSuffix(types, "'shell', 'ssh', 'telnet', 'ushell', 'websocket']") {
				t.Fatalf("%s: %s", row.Name, types)
			}
			want = append(want, said)
		}
		said := "it is accepted"
		if err != nil {
			said, _, _ = strings.Cut(err.Error(), " — must be one of [")
		}
		if !slices.Contains(want, said) {
			t.Errorf("%s: %s, want one of %q", row.Name, said, want)
		}
	}
}

func TestExternalSessionDefinition(t *testing.T) {
	if _, err := sessionFromMapping(map[string]any{"session_id": "_worker", "connector_type": "external"}, "sessions"); err == nil {
		t.Fatal("accepted an invalid id")
	}
	sd, err := sessionFromMapping(map[string]any{"session_id": "worker", "connector_type": "external"}, "sessions")
	if err != nil || sd.AutoStart || sd.InputMode != "hijack" {
		t.Fatalf("configuration %+v %v", sd, err)
	}
	if _, err = sessionFromMapping(map[string]any{"session_id": "worker", "connector_type": "external", "cmd": "shell"}, "sessions"); err == nil {
		t.Fatal("accepted a program")
	}
}
