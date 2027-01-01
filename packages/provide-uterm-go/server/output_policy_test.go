//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestOutputPolicyRequiresGate(t *testing.T) {
	ts := newTestServer(t, nil)
	deps := ts.srv.deps
	deps.Config.Governance.OutputPolicy = "default"
	if _, err := New(deps); err == nil || !strings.Contains(err.Error(), "governance.output_policy") {
		t.Fatalf("New = %v", err)
	}
}

func TestOutputPolicyCorpus(t *testing.T) {
	var cases struct {
		Sample, Default string
		Answers         []struct {
			Answer map[string]any
			Text   *string
		}
	}
	raw, err := os.ReadFile(sharedcorpus.Path(t, "output_policy.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	for i, c := range cases.Answers {
		want := cases.Default
		if c.Text != nil {
			want = *c.Text
		}
		got := hub.NewStreamRedactor(outputRules(c.Answer)).Redact(cases.Sample)
		if got != want {
			t.Errorf("case %d: got %q, want %q", i, got, want)
		}
	}
}
