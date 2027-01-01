//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package overlay consumes one local key without forwarding it to the program.
package overlay

import (
	"errors"
	"strings"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vt"
)

const pasteEnd = "\x1b[201~"

// OverlayEvent has Kind "pending", "key" (one Unicode scalar), or "cancelled".
type OverlayEvent struct {
	Kind string
	Key  string
}

// LocalOverlay belongs to a single local input loop. Its zero value is closed.
type LocalOverlay struct {
	prompt  string
	mode    string
	buf     []byte
	count   int
	escaped bool
}

// NewLocalOverlay rejects unsafe text and reserves one column for line wrap.
func NewLocalOverlay(prompt string, cols int) (*LocalOverlay, error) {
	if cols < 2 || cols > 2048 || len(prompt) > 4*cols || !utf8.ValidString(prompt) || strings.Trim(prompt, " ") == "" {
		return nil, errors.New("expected a visible prompt and 2 to 2048 columns")
	}
	for _, ch := range prompt {
		width := vt.CellWidth(string(ch))
		if width <= 0 || width >= cols {
			return nil, errors.New("prompt contains an unsafe character or does not fit")
		}
		cols -= width
	}
	return &LocalOverlay{prompt: prompt, mode: "text"}, nil
}

// Draw paints the top row on the local attachment. Keep emulating program output.
func (o *LocalOverlay) Draw() string {
	if o.mode == "" {
		return ""
	}
	return "\x1b7\x1b[H\x1b[0m\x1b[2K\x1b[7m" + o.prompt + "\x1b[0m\x1b8"
}

// Cancel aborts a read, including on timeout or disconnect.
func (o *LocalOverlay) Cancel() OverlayEvent {
	o.mode = ""
	o.buf = nil
	return OverlayEvent{Kind: "cancelled"}
}

// Restore returns the local client's current trusted repaint once on every exit path.
func (o *LocalOverlay) Restore(screen string) string {
	o.Cancel()
	if o.prompt == "" {
		return ""
	}
	o.prompt = ""
	return screen
}

// Feed consumes the whole read. Keep giving this prompt all local input while
// pending, including a split paste. A lone Escape needs a caller's timeout.
func (o *LocalOverlay) Feed(data []byte) OverlayEvent {
	if o.mode == "" {
		return o.Cancel()
	}
	for _, b := range data {
		if event := o.push(b); event.Kind != "" {
			o.Cancel()
			return event
		}
	}
	return OverlayEvent{Kind: "pending"}
}

func (o *LocalOverlay) push(b byte) OverlayEvent {
	switch o.mode {
	case "text":
		if len(o.buf) == 0 && b == 27 {
			o.mode = "escape"
			break
		}
		o.buf = append(o.buf, b)
		if utf8.FullRune(o.buf) {
			if !utf8.Valid(o.buf) || vt.CellWidth(string(o.buf)) <= 0 {
				return o.Cancel()
			}
			return OverlayEvent{Kind: "key", Key: string(o.buf)}
		}
	case "escape":
		switch b {
		case '[', 'O':
			o.mode = "sequence"
			o.buf = append(o.buf, b)
		case ']', 'P', 'X', '^', '_':
			o.mode = "string"
		default:
			return o.Cancel()
		}
	case "sequence":
		return o.sequence(b)
	case "string":
		if b == 7 || o.escaped && b == '\\' {
			return o.Cancel()
		}
		o.escaped = b == 27
	case "mouse":
		o.count--
		if o.count == 0 {
			return o.Cancel()
		}
	case "paste":
		switch b {
		case pasteEnd[o.count]:
			o.count++
			if o.count == len(pasteEnd) {
				return o.Cancel()
			}
		case 27:
			o.count = 1
		default:
			o.count = 0
		}
	}
	return OverlayEvent{}
}

func (o *LocalOverlay) sequence(b byte) OverlayEvent {
	if b >= 0x40 && b <= 0x7e {
		switch {
		case string(o.buf) == "[200" && b == '~':
			o.mode = "paste"
		case string(o.buf) == "[" && b == 'M':
			o.mode = "mouse"
			o.count = 3
		default:
			return o.Cancel()
		}
	} else if len(o.buf) < 5 {
		o.buf = append(o.buf, b)
	}
	return OverlayEvent{}
}
