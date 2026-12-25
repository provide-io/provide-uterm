//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "testing"

// A worker is who has the token. Without one, a blank one included, nobody is,
// unless the program that builds the hub says that anybody may be.
func TestAdmitsWorker(t *testing.T) {
	token, blank := "t0ken", " "
	for _, c := range []struct {
		name            string
		token           *string
		open            bool
		presented       string
		isToken, admits bool
	}{
		{"the token", &token, false, "t0ken", true, true},
		{"another token", &token, false, "other", false, false},
		{"another token of an open hub", &token, true, "other", false, false},
		{"no token configured", nil, false, "", false, false},
		{"a blank token configured", &blank, false, " ", false, false},
		{"an open hub", nil, true, "", false, true},
		{"an open hub with a blank token", &blank, true, "any", false, true},
	} {
		h, _ := newTestHub(t, func(cfg *TermHubConfig) {
			cfg.WorkerToken, cfg.AllowWorkersWithoutToken = c.token, c.open
		})
		mustEqual(t, h.IsWorkerToken(c.presented), c.isToken, c.name+": is the token")
		mustEqual(t, h.AdmitsWorker(c.presented), c.admits, c.name+": is admitted")
	}
}
