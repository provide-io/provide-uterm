//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package embed

// TelnetPolicy supplies host answers for IAC mechanics.
type TelnetPolicy interface {
	TerminalType() string
	WindowSize() (cols, rows int)
	OnOption(command, option byte) []byte
	OnSubnegotiation(option byte, body []byte) []byte
}

// DefaultTelnetPolicy is ANSI 80×25 with minimal option answers.
type DefaultTelnetPolicy struct {
	Term string
	Cols int
	Rows int
}

func (p DefaultTelnetPolicy) TerminalType() string {
	if p.Term == "" {
		return "ANSI"
	}
	return p.Term
}
func (p DefaultTelnetPolicy) WindowSize() (int, int) {
	c, r := p.Cols, p.Rows
	if c <= 0 {
		c = 80
	}
	if r <= 0 {
		r = 25
	}
	return c, r
}
func (p DefaultTelnetPolicy) OnOption(command, option byte) []byte {
	const iac, will, wont, doCmd, dont = 255, 251, 252, 253, 254
	switch command {
	case doCmd:
		return []byte{iac, will, option}
	case will:
		return []byte{iac, doCmd, option}
	case wont:
		return []byte{iac, dont, option}
	case dont:
		return []byte{iac, wont, option}
	default:
		return nil
	}
}
func (p DefaultTelnetPolicy) OnSubnegotiation(option byte, body []byte) []byte {
	const iac, sb, se = 255, 250, 240
	if option == 24 && len(body) > 0 && body[0] == 1 {
		out := []byte{iac, sb, 24, 0}
		for _, char := range p.TerminalType() {
			// ASCII is all that a terminal type can be told in.
			if char > 127 {
				char = '?'
			}
			out = append(out, byte(char))
		}
		return append(out, iac, se)
	}
	if option == 31 {
		c, r := p.WindowSize()
		return []byte{iac, sb, 31, byte(c >> 8), byte(c), byte(r >> 8), byte(r), iac, se}
	}
	return nil
}
