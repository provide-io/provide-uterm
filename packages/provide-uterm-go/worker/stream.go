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
	state                  int
	pending                strings.Builder
	overflow               bool
	flags, modify          int
	foreground, background string
	stack                  []int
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
				s.finishOSC(&visible, &replies)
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
				s.finishOSC(&visible, &replies)
			} else {
				s.appendRune(r)
			}
		case control:
			if r >= 0x40 && r <= 0x7e {
				s.state = ground
				if !s.overflow {
					if r == 'n' || r == 'p' {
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

func (s *workerScreen) finishOSC(out, replies *strings.Builder) {
	s.state = ground
	body := s.pending.String()
	if s.overflow {
		return
	}
	switch body {
	case "10;?":
		reportColor(replies, 10, s.foreground)
	case "11;?":
		reportColor(replies, 11, s.background)
	default:
		if strings.HasPrefix(body, "8;") || strings.Contains(body, ";?") {
			return
		}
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
	case 'p':
		s.reportMode(body, replies)
		return
	case 't', 'x', 'q':
		// Window reports, DECREQTPARM and XTVERSION.
		if final != 'q' || !strings.HasSuffix(body, " ") {
			return
		}
	case 'u':
		if body != "" && strings.ContainsRune("<=>?", rune(body[0])) {
			if body == "?" {
				fmt.Fprintf(replies, "\x1b[?%du", s.flags)
			} else if body[0] != '?' && s.keyboard(body) {
				fmt.Fprintf(out, "\x1b[=%du", s.flags)
			}
			return
		}
	case 'm':
		if strings.Contains(body, ":") {
			body = simpleSGR(body)
			if body == "" {
				return
			}
		}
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

// simpleSGR converts the colon subparameters that our screen can paint
// to ordinary SGR parameters, ignoring unsupported groups as a unit.
func simpleSGR(body string) string {
	var params []string
	for group := range strings.SplitSeq(body, ";") {
		fields := strings.Split(group, ":")
		switch {
		case len(fields) == 1:
			params = append(params, group)
		case fields[0] == "4" && len(fields) == 2:
			switch fields[1] {
			case "0":
				params = append(params, "24")
			case "1", "2", "3", "4", "5":
				params = append(params, "4")
			}
		case fields[0] == "38" || fields[0] == "48":
			if len(fields) == 6 && fields[2] == "" && fields[1] == "2" {
				fields = append(fields[:2], fields[3:]...)
			}
			if (len(fields) == 3 && fields[1] == "5" || len(fields) == 5 && fields[1] == "2") && validChannels(fields[2:]) {
				params = append(params, fields...)
			}
		}
	}
	return strings.Join(params, ";")
}

func validChannels(values []string) bool {
	for _, v := range values {
		if _, err := strconv.ParseUint(v, 10, 8); err != nil {
			return false
		}
	}
	return true
}

func reportColor(replies *strings.Builder, op int, color string) {
	if color == "" {
		return
	}
	v := strings.ToLower(color)
	fmt.Fprintf(replies, "\x1b]%d;rgb:%s%s/%s%s/%s%s\x1b\\", op, v[1:3], v[1:3], v[3:5], v[3:5], v[5:], v[5:])
}

func (s *workerScreen) reportMode(body string, replies *strings.Builder) {
	if !strings.HasPrefix(body, "?") || !strings.HasSuffix(body, "$") {
		return
	}
	mode, err := strconv.ParseUint(body[1:len(body)-1], 10, 32)
	if err != nil {
		return
	}
	status := 0
	switch mode {
	case 1, 5, 6, 7, 25, 47, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1047, 1049, 2004:
		status = 2
		if s.Screen().HasMode(int(mode) << 5) {
			status = 1
		}
	}
	fmt.Fprintf(replies, "\x1b[?%d;%d$y", mode, status)
}
