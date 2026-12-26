//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestSecurityHeadersCorpus replays securityheaders_golden: the headers of every answer.
func TestSecurityHeadersCorpus(t *testing.T) {
	var corpus struct {
		DefaultMode string   `json:"default_mode"`
		HeaderOrder []string `json:"header_order"`
		Resolved    []struct {
			Name, Mode string
			Overrides  json.RawMessage
			Headers    [][2]string
		}
		SchemaDefault [][2]string `json:"schema_default"`
	}
	sharedcorpus.Read(t, "securityheaders", &corpus)
	resolved := func(config *serverconfig.SecurityConfig) [][2]string {
		headers := [][2]string{}
		for _, header := range ResolveSecurityHeaders(config) {
			headers = append(headers, [2]string{header.Name, header.Value})
		}
		return headers
	}
	order := []string{}
	for _, header := range securityFieldOrder {
		order = append(order, header.header)
	}
	sharedcorpus.Same(t, "header_order", order, corpus.HeaderOrder)
	config, err := serverconfig.ConfigFromMapping(map[string]any{})
	if err != nil {
		t.Fatal(err)
	}
	sharedcorpus.Same(t, "default_mode", config.Security.Mode, corpus.DefaultMode)
	sharedcorpus.Same(t, "schema_default", resolved(&config.Security), corpus.SchemaDefault)
	for _, row := range corpus.Resolved {
		security := serverconfig.SecurityConfig{Mode: row.Mode}
		if err := json.Unmarshal(row.Overrides, &security); err != nil {
			t.Fatal(err)
		}
		sharedcorpus.Same(t, row.Name, resolved(&security), row.Headers)
	}
}

// TestAuthorizationCorpus replays serverauthz_golden: what a role is good for, and who may
// read which session.
func TestAuthorizationCorpus(t *testing.T) {
	var corpus struct {
		Roles      map[string][]string `json:"role_capabilities"`
		Sessions   []map[string]any
		Principals []struct {
			Name           string
			SubjectID      string  `json:"subject_id"`
			AdminScope     *string `json:"admin_session_scope"`
			Roles, Scopes  []string
			Capabilities   []string
			IsAdmin        bool            `json:"is_admin"`
			CanReadSession map[string]bool `json:"can_read_session"`
			IsOwner        map[string]bool `json:"is_owner"`
		}
	}
	sharedcorpus.Read(t, "serverauthz", &corpus)
	roles := map[string][]string{}
	for role, capabilities := range RoleCapabilities {
		roles[role] = capabilities.Sorted()
	}
	sharedcorpus.Same(t, "role_capabilities", roles, corpus.Roles)

	authz := NewAuthorizationService()
	for _, row := range corpus.Principals {
		who := &Principal{
			SubjectID: row.SubjectID, Roles: NewSet(row.Roles...), Scopes: NewSet(row.Scopes...), AdminSessionScope: row.AdminScope,
		}
		reads, owns := map[string]bool{}, map[string]bool{}
		for _, one := range corpus.Sessions {
			name, session := one["name"].(string), &serverconfig.SessionDefinition{
				SessionID: one["session_id"].(string), Visibility: one["visibility"].(string),
			}
			if owner, owned := one["owner"].(string); owned {
				session.Owner = &owner
			}
			reads[name], owns[name] = authz.CanReadSession(who, session), authz.IsOwner(who, session)
		}
		sharedcorpus.Same(t, row.Name, []any{authz.CapabilitiesFor(who).Sorted(), authz.IsAdmin(who), reads, owns},
			[]any{row.Capabilities, row.IsAdmin, row.CanReadSession, row.IsOwner})
	}
}
