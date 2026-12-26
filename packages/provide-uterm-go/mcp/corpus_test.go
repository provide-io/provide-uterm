//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"context"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestAuthorizationCorpus replays mcpauth_golden: which tools whose caller may use, and
// what the others are told. Its primary_role has no counterpart: nothing asks for one here.
func TestAuthorizationCorpus(t *testing.T) {
	type caller struct {
		Name    string
		Subject string `json:"subject_id"`
		Roles   []string
		Meets   map[string]bool
		May     map[string]bool
	}
	var corpus struct {
		Default    caller `json:"default_principal"`
		Principals []caller
		Resolution []caller
		Denials    []map[string]any
	}
	sharedcorpus.Read(t, "mcpauth", &corpus)
	if len(corpus.Principals) == 0 || len(corpus.Resolution) == 0 || len(corpus.Denials) == 0 {
		t.Fatal("no rows")
	}
	if got := principalFromHeaders(map[string]string{"X-Uterm-Principal": ""}); got.SubjectID != corpus.Default.Subject {
		t.Errorf("nobody is %q", got.SubjectID)
	}
	for _, row := range corpus.Principals {
		who := newPrincipal(row.Subject, row.Roles...)
		sharedcorpus.Same(t, row.Name, who.Roles, row.Roles)
		for role, want := range row.Meets {
			if got := who.hasAtLeast(role); got != want {
				t.Errorf("%s, at least %s: %t", row.Name, role, got)
			}
		}
		for tool, want := range row.May {
			minimum, known := requiredRole(tool)
			if got := who.hasAtLeast(minimum); !known || got != want {
				t.Errorf("%s, %s: %t", row.Name, tool, got)
			}
		}
	}
	configured := newPrincipal("configured", "operator")
	for _, row := range corpus.Resolution {
		ctx := context.Background()
		if row.Name == "an authenticated transport" {
			ctx = WithPrincipal(ctx, newPrincipal(row.Subject, row.Roles...))
		}
		if got := resolvePrincipal(ctx, configured); got.SubjectID != row.Subject {
			t.Errorf("%s: %q, want %q", row.Name, got.SubjectID, row.Subject)
		}
	}
	for _, want := range corpus.Denials {
		var roles []string
		for _, role := range want["principal_roles"].([]any) {
			roles = append(roles, role.(string))
		}
		got := denyPayload(want["tool"].(string), want["required_role"].(string), newPrincipal(want["principal"].(string), roles...))
		sharedcorpus.Same(t, want["tool"].(string), got, want)
	}
}

// TestToolsCorpus replays mcptools_golden: which sessions a tool may make, and what of a
// screen it is told.
func TestToolsCorpus(t *testing.T) {
	var corpus struct {
		Configs []struct {
			Name          string
			ConnectorType string `json:"connector_type"`
			URL, Host     *string
			Port          *int
			Rejection     map[string]any
		}
		Snapshots []struct {
			Name      string
			Snapshot  map[string]any
			Output    string
			TailLines *int `json:"tail_lines"`
			Cleaned   map[string]any
		}
	}
	sharedcorpus.Read(t, "mcptools", &corpus)
	if len(corpus.Configs) == 0 || len(corpus.Snapshots) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Configs {
		sharedcorpus.Same(t, row.Name, validateSessionCreateConfig(row.ConnectorType, row.URL, row.Port, row.Host), row.Rejection)
	}
	for _, row := range corpus.Snapshots {
		sharedcorpus.Same(t, row.Name, cleanSnapshot(row.Snapshot, row.Output, row.TailLines), row.Cleaned)
	}
}
