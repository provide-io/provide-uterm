//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// Who may see a session nobody chose a visibility for is
// security.default_session_visibility.
func TestSessionsTakeTheConfiguredVisibility(t *testing.T) {
	for _, visibility := range []string{"public", "operator", "private"} {
		cfg := serverconfig.DefaultServerConfig()
		cfg.Sessions = nil
		cfg.Security.DefaultSessionVisibility = visibility
		r := NewSessionRegistry(cfg)
		status, err := r.CreateSession(context.Background(), map[string]any{"session_id": "s"})
		if err != nil || status.Visibility != visibility {
			t.Errorf("under %q a session is %+v, %v", visibility, status, err)
		}
		chosen, err := r.CreateSession(context.Background(), map[string]any{"session_id": "t", "visibility": "operator"})
		if err != nil || chosen.Visibility != "operator" {
			t.Errorf("under %q a chosen visibility is %+v, %v", visibility, chosen, err)
		}
	}
}

// A visibility no reader knows is refused, with the reference's words, and
// changes nothing.
func TestUnknownVisibilityIsRefused(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	ctx := context.Background()
	if _, err := r.CreateSession(ctx, map[string]any{"session_id": "s", "visibility": "private"}); err != nil {
		t.Fatal(err)
	}
	const values = "visibility must be 'public', 'operator', or 'private'"
	for _, row := range []struct {
		value           any
		created, edited string
	}{
		{"secret", values + ", got: 'secret'", "Value error, invalid visibility for s: 'secret'"},
		{"", values + ", got: ''", "Value error, invalid visibility for s: ''"},
		{nil, values, values},
		{true, values, values},
		{float64(7), values, values},
	} {
		_, err := r.CreateSession(ctx, map[string]any{"session_id": "new", "visibility": row.value})
		if want := row.created; err == nil || err.Error() != want {
			t.Errorf("create with %v: %v, want %s", row.value, err, want)
		}
		_, err = r.UpdateSession(ctx, "s", map[string]any{"visibility": row.value, "display_name": "renamed"})
		if want := row.edited; err == nil || err.Error() != want {
			t.Errorf("update with %v: %v, want %s", row.value, err, want)
		}
	}
	if _, exists := r.GetDefinition(ctx, "new"); exists {
		t.Error("a refused create left a session")
	}
	if def, _ := r.GetDefinition(ctx, "s"); def.Visibility != "private" || def.DisplayName != "s" {
		t.Errorf("a refused update changed %+v", def)
	}
}
