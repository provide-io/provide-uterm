//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"slices"
	"sync"
	"time"
)

const (
	clientCutText = 6
	maxCutText    = 1 << 20
	// leaseWatch is how soon a console is left with nothing pressed once the lease
	// has ended.
	leaseWatch = 100 * time.Millisecond
)

// relayInput passes what a viewer sends on to a console: keys, clicks and pastes only
// as long as mayInject says so, which is asked for each of them. It knows what it
// passed on as pressed, and lets go of it when that ends or the viewer goes.
type relayInput struct {
	mayInject func() bool

	mu      sync.Mutex // for all of a message, and what is written to dst
	dst     io.Writer
	keys    []uint32 // that are pressed, in that order
	pointer []byte   // the last pointer event, if a button is pressed in it
	let     bool     // go of something
}

// run reads what the viewer src sends until that ends or is in no order.
func (in *relayInput) run(src io.Reader) error {
	over, watched := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(watched)
		in.watch(over)
	}()
	defer func() {
		close(over)
		<-watched
		in.mu.Lock()
		defer in.mu.Unlock()
		in.letGo()
	}()
	if err := in.handshake(src); err != nil {
		return err
	}
	for {
		message, err := readMessage(src)
		if err != nil {
			return err
		}
		if err := in.pass(message); err != nil {
			return err
		}
	}
}

// watch lets go of what is pressed soon after the lease has ended.
func (in *relayInput) watch(over <-chan struct{}) {
	ticker := time.NewTicker(leaseWatch)
	defer ticker.Stop()
	for {
		select {
		case <-over:
			return
		case <-ticker.C:
			in.mu.Lock()
			if !in.mayInject() {
				in.letGo()
			}
			in.mu.Unlock()
		}
	}
}

// handshake passes on the version, the security type, which is none, and ClientInit.
func (in *relayInput) handshake(src io.Reader) error {
	var hello [14]byte
	if _, err := io.ReadFull(src, hello[:12]); err != nil {
		return err
	}
	if err := in.write(hello[:12]); err != nil {
		return err
	}
	if _, err := io.ReadFull(src, hello[12:13]); err != nil {
		return err
	}
	if hello[12] != 1 {
		return fmt.Errorf("unsupported security type %d", hello[12])
	}
	if err := in.write(hello[12:13]); err != nil {
		return err
	}
	if _, err := io.ReadFull(src, hello[13:]); err != nil {
		return err
	}
	return in.write(hello[13:])
}

// readMessage reads one message of a client, all of it.
func readMessage(src io.Reader) ([]byte, error) {
	message := make([]byte, 1, 20)
	if _, err := io.ReadFull(src, message); err != nil {
		return nil, err
	}
	more := func(size int) error {
		had := len(message)
		message = append(message, make([]byte, size)...)
		_, err := io.ReadFull(src, message[had:])
		return err
	}
	switch message[0] {
	case ClientSetPixelFormat:
		return message, more(19)
	case ClientSetEncodings:
		if err := more(3); err != nil {
			return nil, err
		}
		return message, more(4 * int(binary.BigEndian.Uint16(message[2:])))
	case ClientFramebufferUpdateRequest:
		return message, more(9)
	case ClientKeyEvent:
		return message, more(7)
	case ClientPointerEvent:
		return message, more(5)
	case clientCutText:
		if err := more(7); err != nil {
			return nil, err
		}
		length := binary.BigEndian.Uint32(message[4:])
		if length > maxCutText {
			return nil, errors.New("ClientCutText too large")
		}
		return message, more(int(length))
	default:
		// How long it is, is not known.
		return nil, fmt.Errorf("unknown RFB client message type: %d", message[0])
	}
}

func (in *relayInput) write(message []byte) error {
	in.mu.Lock()
	defer in.mu.Unlock()
	_, err := in.dst.Write(message)
	return err
}

// pass writes message to the console, unless it is input that may not be.
func (in *relayInput) pass(message []byte) error {
	in.mu.Lock()
	defer in.mu.Unlock()
	switch message[0] {
	case ClientKeyEvent, ClientPointerEvent, clientCutText:
		if !in.mayInject() {
			in.letGo()
			return nil
		}
	}
	switch message[0] {
	case ClientKeyEvent:
		key := binary.BigEndian.Uint32(message[4:])
		in.keys = slices.DeleteFunc(in.keys, func(pressed uint32) bool { return pressed == key })
		if message[1] != 0 {
			in.keys = append(in.keys, key)
		}
	case ClientPointerEvent:
		if in.pointer = nil; message[1] != 0 {
			in.pointer = message
		}
	}
	_, err := in.dst.Write(message)
	return err
}

// letGo releases what is pressed, the last key first. The caller holds mu.
func (in *relayInput) letGo() {
	for _, key := range slices.Backward(in.keys) {
		_, _ = in.dst.Write(binary.BigEndian.AppendUint32([]byte{ClientKeyEvent, 0, 0, 0}, key))
		in.let = true
	}
	if in.pointer != nil {
		in.pointer[1] = 0
		_, _ = in.dst.Write(in.pointer)
		in.let = true
	}
	in.keys, in.pointer = nil, nil
}
