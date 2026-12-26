//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"testing"
)

// TestRegistryLiveConnBranches covers the "live connector present" branches of
// SetMode/AnalyzeSession, which the existing suite does not reach (it queries
// those before starting a session).
func TestRegistryLiveConnBranches(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()

	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("start: %v", err)
	}

	// SetMode with a live connector forwards to conn.SetMode.
	st, err := r.SetMode(ctx, "provide-shell", "hijack")
	if err != nil || st.InputMode != "hijack" {
		t.Fatalf("setmode live = %+v (err %v)", st, err)
	}

	// AnalyzeSession with a live connector attaches the analysis object.
	a, err := r.AnalyzeSession(ctx, "provide-shell")
	if err != nil {
		t.Fatalf("analyze: %v", err)
	}
	if _, ok := a["analysis"]; !ok {
		t.Errorf("live analyze missing analysis key: %v", a)
	}
}
