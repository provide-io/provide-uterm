//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"fmt"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vt"
)

const (
	ground = iota
	escape
	control
	opaque
	osc
	oscEscape
)

// Only the worker may reply to the child. Local and hub viewers receive
// complete display controls, never the requests, even on split reads.
type workerScreen struct {
	*emulator.TerminalEmulator
	state         int
	pending       strings.Builder
	overflow      bool
	flags, modify int
	stack         []int
}

func newWorkerScreen(cols, rows int) *workerScreen {
	e := emulator.NewWithEncoding(cols, rows, "xterm", emulator.UTF8)
	e.Screen().WorkerMode = true
	return &workerScreen{TerminalEmulator: e}
}

func (s *workerScreen) consume(text string) (string, string) {
	var visible, replies strings.Builder
	processed := 0
	// A CPR observes just the bytes preceding it in this read.
	flush := func() {
		if visible.Len() > processed {
			s.Process([]byte(visible.String()[processed:]))
			processed = visible.Len()
		}
	}
	for _, r := range text {
		if s.state == oscEscape {
			if r == '\\' {
				s.finishOSC(&visible)
				continue
			}
			s.state = escape
		}
		if r == '\x1b' {
			if s.state == osc {
				s.state = oscEscape
			} else {
				s.state = escape
			}
			continue
		}
		if s.state != ground && (r == '\x18' || r == '\x1a') {
			s.state = ground
			continue
		}
		switch s.state {
		case ground:
			switch r {
			case '\u0090', '\u0098', '\u009e', '\u009f':
				s.state = opaque
			case '\u009b':
				s.start(control)
			case '\u009d':
				s.start(osc)
			default:
				visible.WriteRune(r)
			}
		case escape:
			s.state = ground
			switch r {
			case 'P', 'X', '^', '_':
				s.state = opaque
			case '[':
				s.start(control)
			case ']':
				s.start(osc)
			case 'Z', '\\':
				// Suppress DECID and the terminator of a discarded string.
			default:
				if r == 'c' {
					s.flags, s.modify, s.stack = 0, 0, nil
				}
				visible.WriteByte('\x1b')
				visible.WriteRune(r)
			}
		case opaque:
			if r == '\u009c' {
				s.state = ground
			}
		case osc:
			if r == '\a' || r == '\u009c' {
				s.finishOSC(&visible)
			} else {
				s.appendRune(r)
			}
		case control:
			if r >= 0x40 && r <= 0x7e {
				s.state = ground
				if !s.overflow {
					if r == 'n' {
						flush()
					}
					s.csi(s.pending.String(), r, &visible, &replies)
				}
			} else {
				s.appendRune(r)
			}
		}
	}
	flush()
	return visible.String(), replies.String()
}

func (s *workerScreen) start(state int) {
	s.state = state
	s.pending.Reset()
	s.overflow = false
}

func (s *workerScreen) appendRune(r rune) {
	if s.pending.Len() >= 4096 {
		s.overflow = true
		return
	}
	s.pending.WriteRune(r)
}

func (s *workerScreen) finishOSC(out *strings.Builder) {
	s.state = ground
	body := s.pending.String()
	if !s.overflow && !strings.Contains(body, ";?") {
		out.WriteString("\x1b]" + body + "\x1b\\")
	}
}

func (s *workerScreen) csi(body string, final rune, out, replies *strings.Builder) {
	switch final {
	case 'c':
		if body == "" || body == "0" {
			replies.WriteString("\x1b[?1;0c")
		}
		return
	case 'n':
		switch body {
		case "5":
			replies.WriteString("\x1b[0n")
		case "6", "?6":
			screen := s.Screen()
			cursor := screen.Cursor()
			row := cursor.Y + 1
			if margins, ok := screen.Margins(); ok && screen.HasMode(vt.DECOM) {
				row -= margins.Top
			}
			fmt.Fprintf(replies, "\x1b[%s%d;%dR", strings.TrimSuffix(body, "6"), row, min(screen.Columns(), cursor.X+1))
		}
		return
	case 't', 'p', 'x', 'q':
		// Window reports, mode queries, DECREQTPARM and XTVERSION.
		if final != 'q' || !strings.HasSuffix(body, " ") {
			return
		}
	case 'u':
		if body != "" && strings.ContainsRune("<=>?", rune(body[0])) {
			if body[0] != '?' && s.keyboard(body) {
				fmt.Fprintf(out, "\x1b[=%du", s.flags)
			}
			return
		}
	case 'm':
		if strings.HasPrefix(body, "?") {
			return
		}
		if body == ">4" {
			s.modify = 0
		} else if value, ok := strings.CutPrefix(body, ">4;"); ok {
			n, err := strconv.ParseUint(value, 10, 2)
			if err != nil || n > 2 {
				return
			}
			s.modify = int(n)
		}
	}
	out.WriteString("\x1b[")
	out.WriteString(body)
	out.WriteRune(final)
}

// Repeated repaints are stack-neutral. Emulate the program's bounded kitty
// stack here and emit absolute settings to both kinds of viewer.
func (s *workerScreen) keyboard(body string) bool {
	param, op, hasOp := strings.Cut(body[1:], ";")
	if param == "" {
		param = "0"
	}
	value, err := strconv.ParseUint(param, 10, 16)
	if err != nil {
		return false
	}
	n := int(value)
	switch body[0] {
	case '<':
		for range max(1, n) {
			if len(s.stack) == 0 {
				s.flags = 0
				break
			}
			s.flags = s.stack[len(s.stack)-1]
			s.stack = s.stack[:len(s.stack)-1]
		}
	case '>':
		if len(s.stack) >= 16 {
			s.stack = s.stack[1:]
		}
		s.stack = append(s.stack, s.flags)
		s.flags = n & 31
	case '=':
		if !hasOp || op == "1" {
			s.flags = n & 31
		} else if op == "2" {
			s.flags |= n & 31
		} else if op == "3" {
			s.flags &^= n
		} else {
			return false
		}
	}
	return true
}
