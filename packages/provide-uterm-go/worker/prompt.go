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
	"fmt"
	"net"
	"os"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/overlay"
)

type promptRequest struct {
	id        uint32
	validator *overlay.LocalOverlay
	result    chan promptResult
}

type promptResult struct {
	key string
	err error
}

var (
	ErrNoAttachment = errors.New("worker: no local attachment")
	ErrPromptActive = errors.New("worker: another prompt is active")
)

// Prompt asks the current local viewer for one printable Unicode scalar.
// An empty key with no error means the viewer cancelled. Supply a deadline
// on ctx to bound the wait. A disconnect aborts the request, never redirects it.
func (h *Host) Prompt(ctx context.Context, label string) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	t := h.terminal
	req, err := t.beginPrompt(label)
	if err != nil {
		return "", err
	}
	select {
	case reply := <-req.result:
		return reply.key, reply.err
	case <-ctx.Done():
		t.mu.Lock()
		if t.prompt == req {
			t.finishPrompt(promptResult{err: ctx.Err()}, true)
		}
		t.mu.Unlock()
		reply := <-req.result
		return reply.key, reply.err
	}
}

func (t *terminal) beginPrompt(label string) (*promptRequest, error) {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.local == nil {
		return nil, ErrNoAttachment
	}
	if t.prompt != nil {
		return nil, ErrPromptActive
	}
	o, err := overlay.NewLocalOverlay(label, t.emu.Cols())
	if err != nil {
		return nil, err
	}
	t.sequence++
	if t.sequence == 0 {
		t.sequence++
	}
	msg := binary.BigEndian.AppendUint32([]byte{record, 'P'}, t.sequence)
	msg = binary.BigEndian.AppendUint16(msg, uint16(t.emu.Cols()))
	msg = binary.BigEndian.AppendUint16(msg, uint16(len(label)))
	if !t.local.enqueue(append(msg, label...)) {
		return nil, net.ErrClosed
	}
	t.prompt = &promptRequest{id: t.sequence, validator: o, result: make(chan promptResult, 1)}
	return t.prompt, nil
}

// Called under mu. Repaint and end travel in a single queue entry so no live
// output can slip between them.
func (t *terminal) finishPrompt(reply promptResult, repaint bool) {
	req := t.prompt
	if req == nil {
		return
	}
	t.prompt = nil
	req.validator.Cancel()
	if repaint {
		msg := binary.BigEndian.AppendUint32([]byte{record, 'E'}, req.id)
		if !t.local.enqueue(append(msg, t.repaint()...)) {
			reply = promptResult{err: net.ErrClosed}
		}
	}
	req.result <- reply
}

func (t *terminal) answer(id uint32, key []byte) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.prompt == nil || id != t.prompt.id {
		return nil
	} // A timed-out reply cannot answer another prompt.
	if len(key) > 0 {
		event := t.prompt.validator.Feed(key)
		if event.Kind != "key" || event.Key != string(key) {
			return errors.New("worker: invalid local prompt reply")
		}
	}
	t.finishPrompt(promptResult{key: string(key)}, true)
	return nil
}

func (t *terminal) localData(ctx context.Context, data []byte) error {
	t.mu.Lock()
	blocked := t.prompt != nil || t.stopped
	t.mu.Unlock()
	if blocked {
		return nil
	}
	return t.Send(ctx, string(data))
}

func (c *client) enqueue(data []byte) bool {
	select {
	case c.out <- data:
		return true
	default:
		_ = c.conn.Close()
		return false
	}
}

func quoteOutput(data []byte) []byte {
	return bytes.ReplaceAll(data, []byte{record}, []byte{record, record})
}

// Re-establish terminal defaults before emitting rows and restoring active
// modes. A mode may have been switched off while a local prompt was visible.
func paint(e *workerScreen) string {
	const reset = "\x1b[2J\x1b[0m\x1b[?6l\x1b[r\x1b[4l\x1b[?7h\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l" +
		"\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[H"
		// Enter the active buffer first. Kitty tracks keyboard flags separately
	// for the main and alternate screens.
	return reset + strings.ReplaceAll(e.ANSIScreen(), "\n", "\r\n") + fmt.Sprintf("\x1b[=%du\x1b[>4;%dm", e.flags, e.modify)
}

func (t *terminal) repaint() []byte { return quoteOutput([]byte(paint(t.emu))) }

// AttachmentChanges reports local connections and disconnections in order.
// If more than 32 changes go unread, the oldest pending change is discarded.
// The channel closes after the final disconnect.
func (h *Host) AttachmentChanges() <-chan bool { return h.terminal.changes }

func (t *terminal) changed(attached bool) {
	select {
	case t.changes <- attached:
	default:
		select {
		case <-t.changes:
		default:
		}
		t.changes <- attached
	}
}

func (t *terminal) detach() {
	if t.local != nil {
		t.finishPrompt(promptResult{err: os.ErrClosed}, false)
		close(t.local.out)
		t.local = nil
		t.changed(false)
	}
}
