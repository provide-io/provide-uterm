//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"context"
	"io"
	"sync"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

// maxWaitingInput is how much input may wait for a program that does not read, in
// bytes. Port of _MAX_WAITING_INPUT.
const maxWaitingInput = 1024 * 1024

// Keyboard types into a terminal, in order. A terminal holds a few KB until its
// program reads them, and whoever writes more waits; here the input waits, and
// nobody else does.
type Keyboard struct {
	terminal  io.Writer
	sessionID string
	gone      func()

	mu      sync.Mutex
	waiting []byte
	typing  bool // typeAll runs
	err     error
}

// NewKeyboard is the keyboard of the session's terminal. gone, if any, is called
// when the terminal takes no more.
func NewKeyboard(terminal io.Writer, sessionID string, gone func()) *Keyboard {
	return &Keyboard{terminal: terminal, sessionID: sessionID, gone: gone}
}

// Write has data typed when the terminal has room for it. What is too much to
// wait is dropped with a warning: a program that reads nothing ends no session.
func (k *Keyboard) Write(data []byte) (int, error) {
	k.mu.Lock()
	defer k.mu.Unlock()
	switch {
	case k.err != nil:
		return 0, k.err
	case len(k.waiting)+len(data) > maxWaitingInput:
		diagnostics.GetLogger(context.Background(), "provide.uterm.pty").Warn(
			"pty_input_dropped", "session_id", k.sessionID, "bytes", len(data))
	case len(data) > 0:
		k.waiting = append(k.waiting, data...)
		if !k.typing {
			k.typing = true
			go k.typeAll()
		}
	}
	return len(data), nil
}

// typeAll writes what waits until nothing does, or the terminal is gone.
func (k *Keyboard) typeAll() {
	const atOnce = 4096
	for next := k.done(0, nil); len(next) > 0; {
		next = next[:min(len(next), atOnce)]
		_, err := k.terminal.Write(next)
		next = k.done(len(next), err)
	}
}

// done takes away what the terminal has taken in, and returns what still waits.
func (k *Keyboard) done(taken int, err error) []byte {
	if err != nil && k.gone != nil {
		defer k.gone() // it may hold a lock that a writer has
	}
	k.mu.Lock()
	defer k.mu.Unlock()
	k.waiting, k.err = k.waiting[taken:], err
	if err != nil {
		k.waiting = nil
	}
	k.typing = len(k.waiting) > 0
	return k.waiting
}
