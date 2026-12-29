//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"bytes"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"

	pb "github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc/gen/litevirt/v1"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// drawingConsole draws without end, and is slow to read what it is sent.
type drawingConsole struct {
	pb.UnimplementedLiteVirtServer
	drew  chan struct{}
	ended chan error

	mu    sync.Mutex
	heard []byte
}

func (c *drawingConsole) hasHeard(all []byte) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return bytes.Equal(c.heard, all)
}

func (c *drawingConsole) ProxyVNC(stream grpc.BidiStreamingServer[pb.VNCData, pb.VNCData]) error {
	go func() {
		picture := &pb.VNCData{Data: make([]byte, 65536)}
		for n := 0; stream.Send(picture) == nil; n++ {
			if n == 16 {
				close(c.drew)
			}
		}
	}()
	for {
		said, err := stream.Recv()
		if err != nil {
			c.ended <- err
			return nil
		}
		c.mu.Lock()
		c.heard = append(c.heard, said.Data...)
		c.mu.Unlock()
		time.Sleep(20 * time.Millisecond)
	}
}

// A console that is still drawing when its page closes hears that everything was let
// go of, whoever did it, and then an orderly end: with a reset it could lose what it
// was sent last.
func TestADrawingConsoleIsNotCutOff(t *testing.T) {
	pressed := join(rfbHandshake(), key(1, 'a'))
	released := join(pressed, key(0, 'a'))
	for _, row := range []struct {
		name  string
		sends []byte
		gone  bool // without a word
	}{
		{"with a key pressed", pressed, false},
		{"with a key pressed, the page gone", pressed, true},
		{"with the key just released", released, false},
	} {
		console := &drawingConsole{drew: make(chan struct{}), ended: make(chan error, 1)}
		listener, err := (&net.ListenConfig{}).Listen(t.Context(), "tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		consoles := grpc.NewServer()
		pb.RegisterLiteVirtServer(consoles, console)
		go func() { _ = consoles.Serve(listener) }()
		conn, err := grpc.NewClient(listener.Addr().String(), grpc.WithTransportCredentials(insecure.NewCredentials()))
		if err != nil {
			t.Fatal(err)
		}
		pages := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			serveRelay(w, r, nil, &withdrawal.Visit{}, conn, "vm1", allowPolicy{}, "s", "l", "p", "op")
		}))
		viewer, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(pages.URL, "http"), nil)
		if err != nil {
			t.Fatal(err)
		}
		viewer.SetReadLimit(1 << 20)
		go func() { // it looks at the pictures
			for {
				if _, _, err := viewer.Read(t.Context()); err != nil {
					return
				}
			}
		}()
		select {
		case <-console.drew:
		case <-time.After(5 * time.Second):
			t.Fatal("nothing is drawn")
		}
		_ = viewer.Write(t.Context(), websocket.MessageBinary, row.sends)
		if row.gone { // which takes along what is still on its way from it
			for deadline := time.Now().Add(5 * time.Second); !console.hasHeard(row.sends) && time.Now().Before(deadline); {
				time.Sleep(time.Millisecond)
			}
			_ = viewer.CloseNow()
		} else {
			_ = viewer.Close(websocket.StatusNormalClosure, "")
		}
		select {
		case err := <-console.ended:
			if err != io.EOF || !console.hasHeard(released) {
				t.Errorf("%s: heard %v, then %v, want %v", row.name, console.heard, err, released)
			}
		case <-time.After(5 * time.Second):
			t.Errorf("%s: the console is still held", row.name)
		}
		pages.Close()
		_ = conn.Close()
		consoles.Stop()
	}
}

// The page is told when its console has ended, and with it that this was no fault.
func TestAPageIsToldThatItsConsoleEnded(t *testing.T) {
	console := &fakeClientStream{recv: make(chan []byte)}
	pages := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		serveRelay(w, r, nil, &withdrawal.Visit{}, &fakeClientConn{stream: console}, "vm1", allowPolicy{}, "s", "l", "p", "op")
	}))
	defer pages.Close()
	viewer, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(pages.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	close(console.recv)
	_, _, err = viewer.Read(t.Context())
	if ended := (websocket.CloseError{}); !errors.As(err, &ended) || ended.Code != websocket.StatusNormalClosure || ended.Reason != "eof" {
		t.Errorf("the viewer is told %v", err)
	}
}

// What a viewer types while the end of the session is on its way is not for the console.
func TestAnEndedSessionTakesNoInput(t *testing.T) {
	over := make(chan struct{})
	if isOver(over) || isOver(nil) {
		t.Error("a session that goes on is over")
	}
	close(over)
	if !isOver(over) {
		t.Error("a session that has ended goes on")
	}
}
