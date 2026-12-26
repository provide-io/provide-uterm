//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"encoding/json"
	"testing"
)

func TestJoinScreenTimeout(t *testing.T) {
	for _, mode := range []string{"", "keep", "warn", "retry", "flood"} {
		input := map[string]any{}
		if mode != "" {
			input["join_screen_timeout"] = mode
		}
		cfg, err := ConfigFromMapping(input)
		if mode == "flood" {
			if err == nil {
				t.Error("accepted unknown mode")
			}
			continue
		}
		if err != nil {
			t.Fatal(err)
		}
		b, err := json.Marshal(cfg)
		if err != nil {
			t.Fatal(err)
		}
		got := map[string]any{}
		if err = json.Unmarshal(b, &got); err != nil {
			t.Fatal(err)
		}
		if mode == "" {
			mode = "keep"
		}
		if got["join_screen_timeout"] != mode {
			t.Errorf("missing mode %q", mode)
		}
	}
}
