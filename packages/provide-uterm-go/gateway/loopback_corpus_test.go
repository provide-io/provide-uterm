//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gateway

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestLoopbackCorpora replays which addresses are this computer's own, of sshpolicy_golden
// and sshserver_golden. They are of the SSH listener that the Python and TypeScript libraries
// offer; the rest of them is about its validators, keys and limits. That listener tells
// localhost by its small letters, and a gateway does not.
func TestLoopbackCorpora(t *testing.T) {
	for _, name := range []string{"sshpolicy", "sshserver"} {
		var corpus struct {
			Loopback []struct {
				Host     string
				Loopback bool
			}
		}
		sharedcorpus.Read(t, name, &corpus)
		if len(corpus.Loopback) == 0 {
			t.Fatal("no rows")
		}
		for _, row := range corpus.Loopback {
			if got := isLoopbackBindHost(row.Host); got != (row.Loopback || row.Host == "LOCALHOST") {
				t.Errorf("%s, %q: %t", name, row.Host, got)
			}
		}
	}
}
