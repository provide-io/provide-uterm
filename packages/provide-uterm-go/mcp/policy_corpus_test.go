//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"encoding/json"
	"maps"
	"os"
	"slices"
	"testing"
)

// policyCorpus is the policy table recorded from Python by
// packages/provide-uterm-ts/testdata/gen_mcppolicy_golden.py.
type policyCorpus struct {
	Roles             map[string]int    `json:"roles"`
	ToolRoles         map[string]string `json:"tool_roles"`
	AllowedConnectors []string          `json:"allowed_connectors"`
}

func loadPolicyCorpus(t *testing.T) policyCorpus {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/mcppolicy_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus policyCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.ToolRoles) == 0 || len(corpus.Roles) == 0 {
		t.Fatal("empty policy corpus")
	}
	return corpus
}

func TestPolicyTableMatchesReference(t *testing.T) {
	corpus := loadPolicyCorpus(t)
	if !maps.Equal(toolRequiredRoles, corpus.ToolRoles) {
		for tool, want := range corpus.ToolRoles {
			if got := toolRequiredRoles[tool]; got != want {
				t.Errorf("%s requires %q, Python %q", tool, got, want)
			}
		}
		t.Errorf("table has %d tools, Python %d", len(toolRequiredRoles), len(corpus.ToolRoles))
	}
	for role, want := range corpus.Roles {
		if got := rankOf(role); got != want {
			t.Errorf("rank of %q = %d, Python %d", role, got, want)
		}
	}
	if got := slices.Sorted(maps.Keys(allowedConnectorTypes)); !slices.Equal(got, corpus.AllowedConnectors) {
		t.Errorf("allowed connectors = %v, Python %v", got, corpus.AllowedConnectors)
	}
}

// TestEveryToolIsGuardedByItsOwnPolicy calls every served tool as each role: the
// table says nothing if a tool is guarded under another tool's name.
func TestEveryToolIsGuardedByItsOwnPolicy(t *testing.T) {
	corpus := loadPolicyCorpus(t)
	for _, role := range []string{"viewer", "operator", "admin"} {
		f := &fakeClient{objResp: map[string]any{"ok": true}}
		auth := &AuthorizationContext{DefaultPrincipal: newPrincipal("p", role)}
		tools := slices.Concat(hijackTools(f, auth), sessionTools(f, auth), guiTools(f, auth))
		if len(tools) != len(corpus.ToolRoles) {
			t.Fatalf("%d tools served, Python has %d", len(tools), len(corpus.ToolRoles))
		}
		for _, tool := range tools {
			name := tool.Tool.Name
			required := corpus.ToolRoles[name]
			got := invoke(t, tool, neededArgs(t, tool))
			denied := got["error"] == "authorization_denied"
			if want := corpus.Roles[role] < corpus.Roles[required]; denied != want {
				t.Errorf("%s as %s: denied = %v, Python %v", name, role, denied, want)
			}
			if denied && (got["tool"] != name || got["required_role"] != required) {
				t.Errorf("%s as %s: denial names %v (%v)", name, role, got["tool"], got["required_role"])
			}
		}
	}
}

// neededArgs is a value for each argument that a tool cannot be called without.
func neededArgs(t *testing.T, tool serverTool) map[string]any {
	t.Helper()
	var schema struct {
		Properties map[string]struct{ Type string }
		Required   []string
	}
	if err := json.Unmarshal(tool.Tool.RawInputSchema, &schema); err != nil {
		t.Fatal(err)
	}
	values := map[string]any{"string": "x", "integer": 1, "number": 1, "array": []any{"x"}}
	args := map[string]any{}
	for _, name := range schema.Required {
		args[name] = values[schema.Properties[name].Type]
	}
	return args
}

// The ids become path segments of the REST call, so a bad one never gets there.
func TestGUIToolsRejectBadIDs(t *testing.T) {
	f, tools := guiFixture()
	for _, tool := range tools {
		for _, args := range []map[string]any{
			{"worker_id": "../admin", "hijack_id": "h1"},
			{"worker_id": "", "hijack_id": "h1"},
			{"worker_id": "w1", "hijack_id": "../h1"},
		} {
			if tool.Tool.Name == "gui_hijack_begin" && args["worker_id"] == "w1" {
				continue // takes no hijack id
			}
			all := neededArgs(t, tool)
			maps.Copy(all, args)
			if got := invoke(t, tool, all); got["success"] != false {
				t.Errorf("%s %v = %v", tool.Tool.Name, args, got)
			}
		}
	}
	if len(f.calls) != 0 {
		t.Errorf("bad ids reached the client: %v", f.calls)
	}
}
