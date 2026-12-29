//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"bytes"
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

func key(down, which byte) []byte { return []byte{ClientKeyEvent, down, 0, 0, 0, 0, 0, which} }

func pointer(buttons, x byte) []byte { return []byte{ClientPointerEvent, buttons, 0, x, 0, 9} }

func join(parts ...[]byte) []byte { return bytes.Join(parts, nil) }

// What is pressed when the viewer goes is let go of, the last key first, and a button
// where it was pressed; what the viewer let go of itself is not.
func TestARelayLetsGoOfWhatIsPressed(t *testing.T) {
	for name, row := range map[string]struct{ sent, letGo []byte }{
		"nothing pressed":       {nil, nil},
		"two keys":              {join(key(1, 'a'), key(1, 'b')), join(key(0, 'b'), key(0, 'a'))},
		"one of two":            {join(key(1, 'a'), key(1, 'b'), key(0, 'b')), key(0, 'a')},
		"a key that repeats":    {join(key(1, 'a'), key(1, 'a')), key(0, 'a')},
		"a button, then a move": {join(pointer(1, 5), pointer(1, 6)), pointer(0, 6)},
		"a button and no more":  {join(pointer(1, 5), pointer(0, 6)), nil},
		"a key and a button":    {join(key(1, 'a'), pointer(4, 5)), join(key(0, 'a'), pointer(0, 5))},
	} {
		var out bytes.Buffer
		sent := join(rfbHandshake(), row.sent)
		if err := relayed(&out, allowPolicy{}, "op").run(bytes.NewReader(sent)); err != io.EOF {
			t.Errorf("%s: %v", name, err)
		}
		if want := join(sent, row.letGo); !bytes.Equal(out.Bytes(), want) {
			t.Errorf("%s: %v, want %v", name, out.Bytes(), want)
		}
	}
}

// The end of the lease is enough, once, with a viewer who does nothing more or one who
// goes on.
func TestARelayLetsGoWhenTheLeaseEnds(t *testing.T) {
	for name, more := range map[string][]byte{"does nothing more": nil, "goes on": key(1, 'b')} {
		synctest.Test(t, func(t *testing.T) {
			var out bytes.Buffer
			var over atomic.Bool
			input := &relayInput{dst: &out, mayInject: func() bool { return !over.Load() }}
			viewer, sends := io.Pipe()
			done := make(chan error)
			go func() { done <- input.run(viewer) }()
			before := join(rfbHandshake(), key(1, 'a'))
			_, _ = sends.Write(before)
			time.Sleep(2 * leaseWatch)
			input.mu.Lock()
			early := out.Len()
			input.mu.Unlock()
			if early != len(before) {
				t.Errorf("%s: let go too early", name)
			}
			over.Store(true)
			_, _ = sends.Write(more)
			time.Sleep(2 * leaseWatch)
			_ = sends.Close()
			if err := <-done; err != io.EOF {
				t.Errorf("%s: %v", name, err)
			}
			if want := join(before, key(0, 'a')); !bytes.Equal(out.Bytes(), want) {
				t.Errorf("%s: %v, want %v", name, out.Bytes(), want)
			}
		})
	}
}

// deafStream is a console that does not end when the relay does, and may not read.
type deafStream struct {
	fakeClientStream
	stuck chan struct{} // nil = it reads
}

func (s *deafStream) SendMsg(m any) error {
	if s.stuck != nil {
		<-s.stuck
		return io.ErrClosedPipe
	}
	return s.fakeClientStream.SendMsg(m)
}

// A console that does not answer does not keep a relay whose viewer has gone.
func TestARelayDoesNotWaitForeverForItsConsole(t *testing.T) {
	stuck := make(chan struct{})
	defer close(stuck)
	for name, console := range map[string]*deafStream{
		"it does not end":  {},
		"it does not read": {stuck: stuck},
	} {
		console.recv = make(chan []byte, 1)
		opened := make(chan context.Context, 1)
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			serveRelay(w, r, nil, &withdrawal.Visit{}, &fakeClientConn{stream: console, streamCtx: opened}, "vm1", allowPolicy{}, "s", "l", "p", "op")
		}))
		defer server.Close()
		viewer, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(server.URL, "http"), nil)
		if err != nil {
			t.Fatal(err)
		}
		_ = viewer.Write(t.Context(), websocket.MessageBinary, join(rfbHandshake(), key(1, 'a')))
		if console.stuck != nil {
			close(console.recv) // the picture ends first
		} else {
			console.recv <- []byte("picture")
			_, _, _ = viewer.Read(t.Context())
			_ = viewer.CloseNow()
		}
		select {
		case <-(<-opened).Done():
		case <-time.After(3 * relayGrace): // one for each end, and some
			t.Errorf("%s: the relay still waits", name)
		}
	}
}

// The end of the session, or of the right to it, ends the page of its console: what is pressed is let go of,
// nothing more gets in, and the viewer is told, whether the picture moves or not.
func TestARelayEndsWithItsSession(t *testing.T) {
	over := make(chan struct{})
	relayEnds(t, over, &withdrawal.Visit{}, func() { close(over) }, websocket.StatusNormalClosure, "session ended")
}

func TestARelayEndsWithTheRightToIt(t *testing.T) {
	right, end := &withdrawal.Visit{}, withdrawal.AccessChanged
	relayEnds(t, nil, right, func() { right.Finish(end) }, websocket.StatusCode(end.Code), end.Reason)
}

func relayEnds(t *testing.T, over <-chan struct{}, right *withdrawal.Visit, ends func(), code websocket.StatusCode, reason string) {
	t.Helper()
	console := &fakeClientStream{recv: make(chan []byte)}
	defer close(console.recv)
	opened := make(chan context.Context, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		serveRelay(w, r, over, right, &fakeClientConn{stream: console, streamCtx: opened}, "vm1", allowPolicy{}, "s", "l", "p", "op")
	}))
	defer server.Close()
	viewer, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(server.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	sent := func() []byte {
		console.mu.Lock()
		defer console.mu.Unlock()
		return bytes.Join(console.sent, nil)
	}
	pressed := join(rfbHandshake(), key(1, 'a'))
	_ = viewer.Write(t.Context(), websocket.MessageBinary, pressed)
	for deadline := time.Now().Add(relayGrace); !bytes.Equal(sent(), pressed) && time.Now().Before(deadline); {
		time.Sleep(time.Millisecond)
	}
	ends()
	_ = viewer.Write(t.Context(), websocket.MessageBinary, key(1, 'b'))
	_, _, err = viewer.Read(t.Context())
	if ended := (websocket.CloseError{}); !errors.As(err, &ended) || ended.Code != code || ended.Reason != reason {
		t.Errorf("the viewer is told %v", err)
	}
	select {
	case <-(<-opened).Done():
	case <-time.After(3 * relayGrace):
		t.Error("the console is still held")
	}
	if want := join(pressed, key(0, 'a')); !bytes.Equal(sent(), want) {
		t.Errorf("%v, want %v", sent(), want)
	}
}
