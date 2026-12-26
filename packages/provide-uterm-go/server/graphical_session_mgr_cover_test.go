//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
)

type recordingCloser struct{ closed *bool }

func (c recordingCloser) Close() error { *c.closed = true; return nil }

// TestGraphicalSessionManagerNilSession covers the no-session error branches.
func TestGraphicalSessionManagerNilSession(t *testing.T) {
	m := NewGraphicalSessionManager()
	if _, err := m.Screenshot(); err == nil {
		t.Fatal("Screenshot on empty manager must error")
	}
	if err := m.InjectPointer(1, 1, 1); err == nil {
		t.Fatal("InjectPointer on empty manager must error")
	}
	if err := m.InjectKey(1, true); err == nil {
		t.Fatal("InjectKey on empty manager must error")
	}
	// Close with nothing attached is a no-op.
	if err := m.Close(); err != nil {
		t.Fatalf("Close empty: %v", err)
	}
}

// TestGraphicalSessionManagerLifecycle covers Attach, the live-session op paths,
// and Close (cancel + closer).
func TestGraphicalSessionManagerLifecycle(t *testing.T) {
	m := NewGraphicalSessionManager()
	sess := gui.NewMemoryGraphicalSession(8, 8)

	closed := false
	cancelled := false
	m.Attach(sess, recordingCloser{&closed}, func() { cancelled = true })

	if _, err := m.Screenshot(); err != nil {
		t.Fatalf("Screenshot live: %v", err)
	}
	if err := m.InjectPointer(2, 2, 1); err != nil {
		t.Fatalf("InjectPointer live: %v", err)
	}
	if err := m.InjectKey(0x41, true); err != nil {
		t.Fatalf("InjectKey live: %v", err)
	}

	if err := m.Close(); err != nil || !closed || !cancelled {
		t.Fatalf("Close: %v, closed=%v cancelled=%v", err, closed, cancelled)
	}
}
