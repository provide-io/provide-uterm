//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// Whoever watches over what is open is told of each change that says who may see a
// session, once it is one, and of no other.
func TestTheHubIsToldWhoseASessionIs(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	h := hub.NewTermHub(hub.TermHubConfig{})
	var told []string
	h.Registry.OnSessionCreated = func(id string) { told = append(told, id+" is made") }
	h.Registry.OnSessionChanged = func(id string) { told = append(told, id+" changes") }
	r.SetHubLink(context.Background(), h, "", "")
	plainSession(t, r, map[string]any{"session_id": "s"})
	updated(t, r, "s", map[string]any{"display_name": "Renamed", "tags": []any{"a"}})
	updated(t, r, "s", map[string]any{"owner": "bob"})
	updated(t, r, "s", map[string]any{"visibility": "private"})
	if err := r.DeleteSession(context.Background(), "s"); err != nil {
		t.Fatal(err)
	}
	if want := []string{"s is made", "s changes", "s changes", "s changes"}; !reflect.DeepEqual(told, want) {
		t.Errorf("%q", told)
	}
}
