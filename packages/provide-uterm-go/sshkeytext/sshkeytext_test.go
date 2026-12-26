//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshkeytext

import "testing"

func TestWithoutControls(t *testing.T) {
	for text, want := range map[string]string{
		"plain text, größer, 中文 😀":                            "plain text, größer, 中文 😀",
		"\x00a\x1b[2Jb\x7f\u0085\u009fc\u00a0":                "a[2Jbc\u00a0",
		"x\u200e\u200f\u2028\u2029\u202a\u202ey\u2066z\u2069": "xyz",
	} {
		if got := WithoutControls(text); got != want {
			t.Errorf("%q: %q, want %q", text, got, want)
		}
	}
}
