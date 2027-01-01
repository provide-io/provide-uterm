//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
)

const record byte = 0x1d

// At most one partial control record survives between socket reads.
type localInput struct {
	record [11]byte
	used   int
}

func (l *localInput) feed(ctx context.Context, t *terminal, p []byte) error {
	for len(p) > 0 {
		if l.used == 0 {
			data, _, found := bytes.Cut(p, []byte{record})
			if len(data) > 0 {
				if err := t.localData(ctx, data); err != nil {
					return err
				}
			}
			if !found {
				return nil
			}
			p = p[len(data)+1:]
			l.used = 1
			continue
		}
		l.record[l.used] = p[0]
		p = p[1:]
		l.used++
		switch l.used {
		case 2:
			switch l.record[1] {
			case record:
				l.used = 0
				if err := t.localData(ctx, []byte{record}); err != nil {
					return err
				}
			case 'R', 'K':
			// Wait for the entire record, even across short reads.
			default:
				return errors.New("worker: invalid local control record")
			}
		case 6:
			if l.record[1] != 'R' {
				continue
			}
			l.used = 0
			cols := int(binary.BigEndian.Uint16(l.record[2:4]))
			rows := int(binary.BigEndian.Uint16(l.record[4:]))
			if err := t.SetSize(ctx, cols, rows); err != nil {
				return err
			}
		default:
			if l.used < 7 {
				continue
			}
			n := int(l.record[6])
			if n > 4 {
				return errors.New("worker: invalid prompt key length")
			}
			if l.used == 7+n {
				l.used = 0
				if err := t.answer(binary.BigEndian.Uint32(l.record[2:6]), l.record[7:7+n]); err != nil {
					return err
				}
			}
		}
	}
	return nil
}

// Resize sends an atomic size record without delivering bytes to the program.
func (a *attachment) Resize(cols, rows int) error {
	if !ValidSize(cols, rows) {
		return errors.New("worker: invalid terminal size")
	}
	data := [6]byte{record, 'R'}
	binary.BigEndian.PutUint16(data[2:4], uint16(cols))
	binary.BigEndian.PutUint16(data[4:], uint16(rows))
	a.write.Lock()
	defer a.write.Unlock()
	_, err := a.Conn.Write(data[:])
	return err
}

// Write quotes the reserved control byte, leaving all other input unchanged.
func (a *attachment) Write(p []byte) (int, error) {
	a.write.Lock()
	defer a.write.Unlock()
	if a.prompt != nil {
		return a.reply(p)
	}
	sent := 0
	for len(p) > 0 {
		prefix, _, found := bytes.Cut(p, []byte{record})
		if len(prefix) > 0 {
			n, err := a.Conn.Write(prefix)
			sent += n
			if err != nil {
				return sent, err
			}
		}
		if !found {
			break
		}
		if _, err := a.Conn.Write([]byte{record, record}); err != nil {
			return sent, err
		}
		sent++
		p = p[len(prefix)+1:]
	}
	return sent, nil
}
