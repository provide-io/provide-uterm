//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package main

import (
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/manager"
)

// The address of the command line is the one that is judged, and the one that is
// listened on: without a token, none that others can reach.
func TestAnAddressForOthersNeedsAToken(t *testing.T) {
	t.Setenv("UTERM_MANAGER_API_TOKEN", "")
	t.Setenv("UTERM_MANAGER_ALLOW_UNAUTHENTICATED", "")
	for _, host := range []string{"0.0.0.0", "::", "", "192.0.2.1"} {
		cfg := manager.DefaultManagerConfig()
		parseArgs(&cfg, []string{"--host", host, "--port", "0"})
		if err := run(cfg); err == nil || !strings.Contains(err.Error(), "token is required") {
			t.Errorf("%q: %v", host, err)
		}
	}
}
