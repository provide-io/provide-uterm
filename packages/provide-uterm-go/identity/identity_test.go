//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package identity

import (
	"strings"
	"testing"
)

func TestAPersonIsOfATenant(t *testing.T) {
	acme, globex, none := "acme", "globex", ""
	for _, row := range []struct {
		tenant *string
		want   string
	}{{nil, "/ada"}, {&none, "/ada"}, {&acme, "acme/ada"}} {
		if got := In(row.tenant, "ada"); got != row.want {
			t.Errorf("%q, want %q", got, row.want)
		}
	}
	for _, row := range []struct {
		one, other *string
		same       bool
	}{{nil, nil, true}, {&acme, &acme, true}, {&acme, &globex, false}, {&acme, nil, false}, {nil, &acme, false}, {&none, nil, false}} {
		if Same(row.one, row.other) != row.same {
			t.Errorf("%v and %v: same is not %v", row.one, row.other, row.same)
		}
	}
}

func TestTheIDOfATenant(t *testing.T) {
	longest := "a" + strings.Repeat("b", 127)
	for _, row := range []struct {
		text, want string
		cannotBe   bool
	}{
		{text: ""}, {text: "   "},
		{text: "bad tenant!", cannotBe: true}, {text: "-leading", cannotBe: true}, {text: "acme/x", cannotBe: true},
		{text: longest + "b", cannotBe: true}, {text: "acme\nx", cannotBe: true},
		{text: "acme", want: "acme"}, {text: "  acme  ", want: "acme"}, {text: "a.b-c_9", want: "a.b-c_9"}, {text: longest, want: longest},
	} {
		got := CanonicalTenant(row.text)
		if (got != nil) != (row.want != "") || Text(got) != row.want {
			t.Errorf("%q is %q, want %q", row.text, Text(got), row.want)
		}
		configured, err := ConfiguredTenant(row.text)
		if !Same(configured, got) || (err != nil) != row.cannotBe {
			t.Errorf("a setting of %q is %q and %v", row.text, Text(configured), err)
		}
		if err != nil && !strings.HasPrefix(err.Error(), "tenant_id must match "+TenantPattern+", got: ") {
			t.Errorf("%q: %v", row.text, err)
		}
	}
}
