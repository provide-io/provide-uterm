//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sessionid

import (
	"strings"
	"testing"
)

func TestIsValid(t *testing.T) {
	for id, want := range map[string]bool{
		"\u00e9t\u00e9": true, "\u0441\u0435\u0441\u0441\u0438\u044f-1": true, "\u4e2d_\u6587": true, "aZ0_-": true,
		"": false, "a b": false, "a.b": false, "a/b": false, "a\n": false, "cafe\u0301": false,
		"\u0663": true, "\u00aa": true, "\u2167": true, "\u00b2": false, "a\u00bd": false, "\u2460": false,
	} {
		if got := IsValid(id); got != want {
			t.Errorf("%q: %v, want %v", id, got, want)
		}
	}
	for length, want := range map[int]bool{MaxBytes: true, MaxBytes + 1: false} {
		if IsValid(strings.Repeat("a", length)) != want {
			t.Errorf("%d bytes: %v", length, !want)
		}
	}
}
