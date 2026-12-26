//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package emulator

import (
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// Encoding is the codec an emulator decodes the bytes it is fed with: the
// receive_encoding of the Python TerminalEmulator. The zero value is CP437,
// which is the reference's default.
type Encoding int

const (
	// CP437 maps every byte to a character: what a BBS draws its interface
	// in, and what the telnet, SSH and websocket connectors decode, as in the
	// reference.
	CP437 Encoding = iota
	// UTF8 is decoded across reads, so a character split between two arrives
	// whole, and invalid bytes become one U+FFFD per maximal subpart. A UTF-8
	// session also honours DEC special graphics, as the reference's does. It
	// is what a local program writes: the pty_capture and shell connectors.
	UTF8
	// Latin1 is the character of the same number for each byte.
	Latin1
)

// Decoder returns what makes text of one read after the other.
func (e Encoding) Decoder() func(data []byte) string {
	if e == UTF8 {
		return new(screen.UTF8Decoder).Decode
	}
	return e.Decode
}

// Decode makes text of data that is whole.
func (e Encoding) Decode(data []byte) string {
	switch e {
	case UTF8:
		return screen.DecodeUTF8(data)
	case Latin1:
		return controlchannel.WSBytesToChannelStr(data)
	default:
		return screen.DecodeCP437(data)
	}
}

// Encode is the way back: what the encoding has no byte for is "?".
func (e Encoding) Encode(text string) []byte {
	switch e {
	case UTF8:
		return []byte(text)
	case Latin1:
		return controlchannel.ChannelStrToBytes(text)
	default:
		return screen.EncodeCP437(text)
	}
}
