//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"regexp"
	"strings"
	"unicode/utf8"
)

const (
	// keptLines is how many lines are kept: as many as the tallest terminal is expected
	// to show.
	keptLines = 100
	// keptChars is the most that is kept, in code points. In a frame each takes six bytes
	// at most ("\u001b"), and the hub takes no message of more than 1 MiB.
	keptChars = 163840

	escape = "\x1b["
	home   = escape + "H"
)

var colors = regexp.MustCompile(`\x1b\[[0-9;]*m`)

// keptScreen is what a shell showed so far, for whoever comes late: its output since the
// screen was last empty, without what nobody can see any more. The shell does not know
// how large anybody's terminal is; written to an empty one, this gives the screen that
// the others have. Port of shell.terminal._kept_screen.
type keptScreen struct {
	text string
	// The last output was a picture if shape is not empty: that is what it is without its
	// colors, and pictureAt where it begins.
	shape     string
	pictureAt int
}

// add takes what was just shown.
func (k *keptScreen) add(output string) {
	if cleared := strings.LastIndex(output, ClearScreen); cleared >= 0 {
		k.text, output = "", output[cleared:]
	}
	at, shape := len(k.text), ""
	if strings.HasPrefix(output, home) {
		shape = colors.ReplaceAllString(output, "")
		if shape == k.shape {
			at = k.pictureAt // a moving picture: each frame covers the one before it
		}
	}
	// If the screen was cleared, what is shown begins with that and is no picture.
	whole := k.text[:at] + output
	k.text = stillSeen(whole)
	if k.text != whole {
		shape = "" // its beginning is no longer where it was
	}
	k.shape, k.pictureAt = shape, at
}

// stillSeen is text without the lines that scrolled away, and without the first of what is
// too much.
func stillSeen(text string) string {
	if over := utf8.RuneCountInString(text) - keptChars; over > 0 {
		cut := len(text)
		for at := range text {
			if over--; over < 0 {
				cut = at
				break
			}
		}
		// If the first that is kept begins a line, that is where it is cut.
		if line := strings.IndexByte(text[cut-1:], '\n'); line >= 0 {
			cut += line
		}
		text = text[cut:]
	}
	// Only from the last place that was gone to: what comes after it may lie over what was
	// before.
	below := afterLastPosition(text)
	lines := strings.Count(below, "\n")
	if lines <= keptLines {
		return text
	}
	for ; lines > keptLines; lines-- {
		below = below[strings.IndexByte(below, '\n')+1:]
	}
	return below
}

// afterLastPosition is what comes after the last place in text that the cursor was sent to
// (ESC [ row ; column H, or f), and all of it if there is none.
func afterLastPosition(text string) string {
	for before := text; ; {
		at := strings.LastIndex(before, escape)
		if at < 0 {
			return text
		}
		after := strings.TrimLeft(text[at+len(escape):], "0123456789;")
		if after != "" && (after[0] == 'H' || after[0] == 'f') {
			return after[1:]
		}
		before = before[:at]
	}
}
