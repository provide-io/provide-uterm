//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"errors"
	"slices"
)

const (
	// MaxWaitingChars is how many characters may wait for one browser.
	MaxWaitingChars = 1 << 20

	// CloseTooSlow is what a browser is closed with for which too much waits, and
	// CloseTooSlowReason the reason.
	CloseTooSlow       = 1013
	CloseTooSlowReason = "reading too slowly"
)

// ErrTooSlow says that a browser was closed because too much waited for it.
var ErrTooSlow = errors.New(CloseTooSlowReason)

// Held is a frame that waits, how long it is as it is sent, and whether it is output.
type Held[F any] struct {
	Frame  F
	Chars  int
	Output bool
}

// Waiting are the frames that wait for one browser, in order, within MaxWaitingChars.
// Past that the output among them gives way to the last screen. Port of Waiting in
// server/bridge/browser_outbox.py.
type Waiting[F any] struct {
	Frames []Held[F]
	Chars  int
	// Missed is whether output was dropped, for which the last screen is to be sent.
	Missed bool
}

// Left reports whether there is anything to send, be it only the last screen.
func (w *Waiting[F]) Left() bool { return w.Missed || len(w.Frames) > 0 }

// Keep lets frame wait, and reports false if there is too much even without the output.
func (w *Waiting[F]) Keep(frame F, chars int, output bool) bool {
	if output && w.Missed {
		return true
	}
	w.Frames = append(w.Frames, Held[F]{frame, chars, output})
	if w.Chars += chars; w.Chars <= MaxWaitingChars {
		return true
	}
	w.Forget(func(held Held[F]) bool { return held.Output })
	w.Missed = true
	return w.Chars <= MaxWaitingChars
}

// Forget drops those of the frames that which is true of.
func (w *Waiting[F]) Forget(which func(Held[F]) bool) {
	w.Frames = slices.DeleteFunc(w.Frames, which)
	w.Chars = 0
	for _, held := range w.Frames {
		w.Chars += held.Chars
	}
}

// Take is the frame that has waited longest, which waits no more.
func (w *Waiting[F]) Take() F {
	held := w.Frames[0]
	w.Frames = w.Frames[1:]
	w.Chars -= held.Chars
	return held.Frame
}
