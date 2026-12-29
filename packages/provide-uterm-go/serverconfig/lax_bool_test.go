//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import "testing"

func TestBooleansAreReadAsTheReferenceReadsThem(t *testing.T) {
	const invalid, unknown = "Input should be a valid boolean", "Input should be a valid boolean, unable to interpret input"
	for _, row := range []struct {
		value any
		want  bool
		err   string
	}{
		{true, true, ""}, {false, false, ""}, {1, true, ""}, {int64(0), false, ""}, {1.0, true, ""}, {0.0, false, ""},
		{"yes", true, ""}, {"On", true, ""}, {"T", true, ""}, {"y", true, ""}, {"1", true, ""}, {"tRue", true, ""},
		{"NO", false, ""}, {"off", false, ""}, {"f", false, ""}, {"n", false, ""}, {"0", false, ""}, {"false", false, ""},
		{2, false, unknown}, {-1.0, false, unknown}, {0.5, false, invalid}, {"", false, unknown}, {" true", false, unknown},
		{nil, false, invalid}, {[]any{}, false, invalid}, {map[string]any{}, false, invalid},
	} {
		got, err := LaxBool(row.value)
		if text := errText(err); got != row.want || text != row.err {
			t.Errorf("%#v: %v, %q", row.value, got, text)
		}
	}
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}
