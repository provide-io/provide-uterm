//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "testing"

func TestHasOutputPolicy(t *testing.T) {
	h := &TermHub{}
	if h.HasOutputPolicy() {
		t.Fatal("no gate")
	}
	h.outputPolicyGate = NoOpOutputPolicyGate{}
	if h.HasOutputPolicy() {
		t.Fatal("no-op gate")
	}
	h.outputPolicyGate = DefaultRulesOutputPolicyGate{}
	if !h.HasOutputPolicy() {
		t.Fatal("default gate")
	}
}
