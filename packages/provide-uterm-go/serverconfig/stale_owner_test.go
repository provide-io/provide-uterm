//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import "testing"

func TestResumingAsAStaleOwnerIsConfigured(t *testing.T) {
	for want, data := range map[bool]map[string]any{false: {}, true: {"allow_stale_owner_role_resume": true}} {
		cfg, err := ConfigFromMapping(data)
		if err != nil || cfg.AllowStaleOwnerRoleResume != want {
			t.Errorf("%v: %+v, %v", data, cfg, err)
		}
	}
}
