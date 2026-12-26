//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"strings"
	"testing"
	"time"
)

// TestRunListenServesThenCancel covers the happy path through runListen: it binds
// a real loopback telnet listener, serves it, and returns nil when the context is
// cancelled.
func TestRunListenServesThenCancel(t *testing.T) {
	opts := plainListen(freePort(t))
	ctx, cancel := context.WithCancel(context.Background())
	var out bytes.Buffer
	done := make(chan error, 1)
	go func() { done <- runListen(ctx, opts, &out) }()
	time.Sleep(50 * time.Millisecond)
	cancel()
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("runListen returned %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("runListen did not return after cancel")
	}
	if !strings.Contains(out.String(), "telnet://") {
		t.Errorf("banner not printed: %q", out.String())
	}
}
