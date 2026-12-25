//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"errors"
	"strings"
	"sync"
	"testing"
	"time"
)

// typedAll waits until nothing waits for the terminal.
func typedAll(t *testing.T, k *Keyboard) {
	t.Helper()
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(time.Millisecond) {
		k.mu.Lock()
		typing := k.typing
		k.mu.Unlock()
		if !typing {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("still typing")
		}
	}
}

// slowTerminal takes in one write for each value of room.
type slowTerminal struct {
	room chan error
	mu   sync.Mutex
	took strings.Builder
}

func (s *slowTerminal) Write(p []byte) (int, error) {
	if err := <-s.room; err != nil {
		return 0, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.took.Write(p)
}

func TestInputWaitsForATerminalThatIsFull(t *testing.T) {
	terminal := &slowTerminal{room: make(chan error)}
	k := NewKeyboard(terminal, "s1", nil)
	most := strings.Repeat("a", maxWaitingInput-1)
	for _, data := range []string{most, "b", "too much", ""} {
		if n, err := k.Write([]byte(data)); n != len(data) || err != nil {
			t.Fatalf("%d %v", n, err)
		}
	}
	close(terminal.room)
	typedAll(t, k)
	if got := terminal.took.String(); got != most+"b" {
		t.Errorf("%d bytes, ends in %q", len(got), got[len(got)-3:])
	}
	_, _ = k.Write([]byte("again"))
	typedAll(t, k)
	if got := terminal.took.String(); !strings.HasSuffix(got, "bagain") {
		t.Errorf("ends in %q", got[len(got)-8:])
	}
}

func TestATerminalThatIsGoneTakesNoMore(t *testing.T) {
	errGone := errors.New("gone")
	terminal := &slowTerminal{room: make(chan error, 1)}
	told := make(chan struct{})
	k := NewKeyboard(terminal, "s1", func() { close(told) })
	terminal.room <- errGone
	_, _ = k.Write([]byte("x"))
	<-told
	if n, err := k.Write([]byte("y")); n != 0 || !errors.Is(err, errGone) {
		t.Errorf("%d %v", n, err)
	}
}
