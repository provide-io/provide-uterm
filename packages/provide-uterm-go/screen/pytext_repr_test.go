//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package screen

import "testing"

func TestPyStrReprQuotesAsPythonDoes(t *testing.T) {
	for in, want := range map[string]string{
		"": `''`, "../etc": `'../etc'`, "it's": `"it's"`, `say "hi"`: `'say "hi"'`, `both ' and "`: `'both \' and "'`,
		"back\\slash": `'back\\slash'`, "a\nb\rc\td": `'a\nb\rc\td'`, "\x00\x01\x7f": `'\x00\x01\x7f'`, "é": `'é'`,
	} {
		if got := PyStrRepr(in); got != want {
			t.Errorf("%q: %s, want %s", in, got, want)
		}
	}
}
