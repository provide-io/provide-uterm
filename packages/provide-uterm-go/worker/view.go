//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"bufio"
	"bytes"
	"encoding/binary"
	"errors"
	"io"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/overlay"
)

// read protects the decoder and pending paint. write protects prompt and
// reply state so input never interleaves a reply, resize and normal bytes.
type promptClient struct {
	stream   *bufio.Reader
	paint    []byte
	prompt   *overlay.LocalOverlay
	id       uint32
	answered bool
}

var errControl = errors.New("worker: invalid attachment control")

func (a *attachment) readOutput(p []byte) (int, error) {
	if a.stream == nil {
		a.stream = bufio.NewReader(a.Conn)
	}
	for len(a.paint) == 0 {
		b, err := a.stream.ReadByte()
		if err != nil {
			a.write.Lock()
			if a.prompt != nil {
				a.prompt.Restore("")
				a.prompt = nil
			}
			a.write.Unlock()
			return 0, err
		}
		if b != record {
			p[0] = b
			// Batch available output only up to the next control marker.
			data, _ := a.stream.Peek(min(a.stream.Buffered(), len(p)-1))
			plain, _, _ := bytes.Cut(data, []byte{record})
			n := copy(p[1:], plain)
			_, _ = a.stream.Discard(n)
			return n + 1, nil
		}
		op, err := a.stream.ReadByte()
		if err != nil {
			return 0, io.ErrUnexpectedEOF
		}
		switch op {
		case record:
			p[0] = record
			return 1, nil
		case 'P', 'E':
			if err := a.readPrompt(op); err != nil {
				return 0, err
			}
		default:
			return 0, errControl
		}
	}
	n := copy(p, a.paint)
	a.paint = a.paint[n:]
	return n, nil
}

func (a *attachment) readPrompt(op byte) error {
	var head [8]byte
	n := 4
	if op == 'P' {
		n = 8
	}
	if _, err := io.ReadFull(a.stream, head[:n]); err != nil {
		return io.ErrUnexpectedEOF
	}
	id := binary.BigEndian.Uint32(head[:4])
	if op == 'E' {
		a.write.Lock()
		defer a.write.Unlock()
		if a.prompt == nil || a.id != id {
			return errControl
		}
		a.prompt.Restore("")
		a.prompt = nil
		return nil
	}
	cols := int(binary.BigEndian.Uint16(head[4:6]))
	size := int(binary.BigEndian.Uint16(head[6:]))
	if cols < 2 || cols > 512 || size > 4*cols {
		return errControl
	}
	text := make([]byte, size)
	if _, err := io.ReadFull(a.stream, text); err != nil {
		return io.ErrUnexpectedEOF
	}
	prompt, err := overlay.NewLocalOverlay(string(text), cols)
	if err != nil {
		return errControl
	}
	a.write.Lock()
	defer a.write.Unlock()
	if a.prompt != nil {
		return errControl
	}
	a.id, a.prompt, a.answered = id, prompt, false
	a.paint = []byte(prompt.Draw())
	return nil
}

func (a *attachment) reply(p []byte) (int, error) {
	if !a.answered {
		ev := a.prompt.Feed(p)
		if ev.Kind != "pending" {
			a.answered = true
			msg := binary.BigEndian.AppendUint32([]byte{record, 'K'}, a.id)
			msg = append(msg, byte(len(ev.Key)))
			if _, err := a.Conn.Write(append(msg, ev.Key...)); err != nil {
				return 0, err
			}
		}
	}
	return len(p), nil
}
