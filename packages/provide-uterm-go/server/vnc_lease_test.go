//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"io"
	"net/http"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/grpc"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
	pb "github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc/gen/litevirt/v1"
)

// console is the far end of a relay: it keeps what it is sent, and shows pictures.
type console struct {
	grpc.ClientStream
	pictures chan []byte
	mu       sync.Mutex
	got      []byte
	closed   int // how much had come when the relay said that no more would

	still  bool            // it shows nothing, and goes on when no more comes
	ctx    context.Context //nolint:containedctx // what its connection lasts for
	left   chan struct{}   // closed once nothing reads from it any more
	leave  sync.Once
	hungUp chan struct{} // closed with the connection to it
}

func (c *console) Invoke(context.Context, string, any, any, ...grpc.CallOption) error { return nil }

func (c *console) NewStream(ctx context.Context, _ *grpc.StreamDesc, _ string, _ ...grpc.CallOption) (grpc.ClientStream, error) {
	c.ctx = ctx
	return c, nil
}

func (c *console) SendMsg(m any) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.got = append(c.got, m.(*pb.VNCData).Data...)
	return nil
}

func (c *console) RecvMsg(m any) error {
	select {
	case picture, is := <-c.pictures:
		if !is {
			return io.EOF
		}
		m.(*pb.VNCData).Data = picture
		return nil
	case <-c.ctx.Done():
		c.leave.Do(func() { close(c.left) })
		return c.ctx.Err()
	}
}

func (c *console) CloseSend() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed == 0 && !c.still {
		c.closed = len(c.got)
		close(c.pictures)
	}
	return nil
}

// Close is the end of the connection to it.
func (c *console) Close() error {
	close(c.hungUp)
	return nil
}

func (c *console) has(what []byte) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return bytes.Contains(c.got, what)
}

var (
	keyDown    = []byte{4, 1, 0, 0, 0, 0, 0, 'a'}
	keyUp      = []byte{4, 0, 0, 0, 0, 0, 0, 'a'}
	otherKey   = []byte{4, 1, 0, 0, 0, 0, 0, 'b'}
	click      = []byte{5, 1, 0, 10, 0, 20}
	clickEnds  = []byte{5, 0, 0, 10, 0, 20}
	otherClick = []byte{5, 1, 0, 30, 0, 40}
	paste      = []byte{6, 0, 0, 0, 0, 0, 0, 2, 'h', 'i'}
	otherPaste = []byte{6, 0, 0, 0, 0, 0, 0, 2, 'n', 'o'}
	asksAgain  = []byte{3, 1, 0, 0, 0, 0, 0, 64, 0, 48}
)

// relayed is a viewer of a console who holds a lease on worker w1.
func relayed(t *testing.T) (*testServer, *hub.ManualClock, *console, string, *websocket.Conn) {
	t.Helper()
	return relayedAfter(t, func(*testServer) {})
}

// relayedAfter is relayed, whose viewer comes once change is done with the lease.
func relayedAfter(t *testing.T, change func(*testServer)) (*testServer, *hub.ManualClock, *console, string, *websocket.Conn) {
	t.Helper()
	targets := graphical.NewInMemoryRegistry()
	if err := targets.AddStatic(litevirtTarget("gt-lv", "acme", "127.0.0.1:1")); err != nil {
		t.Fatal(err)
	}
	clock := &hub.ManualClock{}
	clock.SetMonotonic(1000)
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.GraphicalTargets, deps.Clock = targets, clock
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: clock, AllowWorkersWithoutToken: true})
	})
	ts.hub = ts.srv.deps.Hub
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", new("acme"))
	lease := acquireLease(t, ts, "w1", tenantHeaders("admin", "acme"))
	change(ts)
	far := &console{pictures: make(chan []byte, 1), left: make(chan struct{}), hungUp: make(chan struct{})}
	before := humanVncDial
	t.Cleanup(func() { humanVncDial = before })
	humanVncDial = func(ctx context.Context, _ *Server, _ *graphical.Definition) (vnc.HumanConsole, *consoleRefusal) {
		screen, err := vnc.OpenLitevirtConsole(ctx, far, "vm1")
		if err != nil {
			return nil, &consoleRefusal{detail: err.Error()}
		}
		return &litevirtScreen{screen, far}, nil
	}
	base, stop := wsServer(t, ts)
	t.Cleanup(stop)
	header := http.Header{}
	for name, value := range tenantHeaders("admin", "acme") {
		header.Set(name, value)
	}
	viewer, _, err := websocket.Dial(t.Context(), base+vncPath("w1", lease, "gt-lv"), &websocket.DialOptions{HTTPHeader: header})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = viewer.CloseNow() })
	send(t, viewer, append([]byte("RFB 003.008\n"), 1, 1))
	return ts, clock, far, lease, viewer
}

func send(t *testing.T, viewer *websocket.Conn, message []byte) {
	t.Helper()
	if err := viewer.Write(t.Context(), websocket.MessageBinary, message); err != nil {
		t.Fatal(err)
	}
}

func arrives(t *testing.T, far *console, message []byte) {
	t.Helper()
	waitUntil(t, 5*time.Second, func() bool { return far.has(message) })
}

// However a lease ends, nobody types over it any more; the picture stays.
func TestAConsoleTakesInputAsLongAsTheLeaseLives(t *testing.T) {
	endings := map[string]func(*testing.T, *testServer, *hub.ManualClock, string){
		"released": func(t *testing.T, ts *testServer, _ *hub.ManualClock, lease string) {
			rec := ts.do("POST", "/worker/w1/hijack/"+lease+"/release", "", tenantHeaders("admin", "acme"))
			if rec.Code != http.StatusOK {
				t.Fatal(rec.Code)
			}
		},
		"expired": func(_ *testing.T, _ *testServer, clock *hub.ManualClock, _ string) { clock.SetMonotonic(1e6) },
		"taken over": func(t *testing.T, ts *testServer, _ *hub.ManualClock, lease string) {
			ts.hub.ReleaseRestHijack("w1", lease)
			acquireLease(t, ts, "w1", tenantHeaders("admin", "acme"))
		},
		"worker gone": func(t *testing.T, ts *testServer, _ *hub.ManualClock, _ string) {
			if _, err := ts.hub.DisconnectWorker(t.Context(), "w1"); err != nil {
				t.Fatal(err)
			}
			if err := ts.hub.PruneIfIdle(t.Context(), "w1"); err != nil {
				t.Fatal(err)
			}
		},
	}
	inputs := map[string][2][]byte{
		"key": {keyDown, otherKey}, "click": {click, otherClick}, "paste": {paste, otherPaste},
	}
	for name, ends := range endings {
		for kind, input := range inputs {
			t.Run(name+", "+kind, func(t *testing.T) {
				ts, clock, far, lease, viewer := relayed(t)
				send(t, viewer, input[0])
				arrives(t, far, input[0])
				ends(t, ts, clock, lease)
				send(t, viewer, input[1])
				send(t, viewer, asksAgain)
				arrives(t, far, asksAgain)
				if far.has(input[1]) {
					t.Error("it was passed on after the lease had ended")
				}
				far.pictures <- []byte("picture")
				if _, picture, err := viewer.Read(t.Context()); err != nil || string(picture) != "picture" {
					t.Errorf("the picture: %q, %v", picture, err)
				}
			})
		}
	}
}

// A lease of nobody's is as good as one's own: what it lets one do is type.
func TestAConsoleTakesInputByALeaseOfNobodys(t *testing.T) {
	_, _, far, _, viewer := relayedAfter(t, func(ts *testServer) { ts.hub.Registry.Get("w1").HijackSession.AcquiredBy = nil })
	send(t, viewer, paste)
	arrives(t, far, paste)
}

// What the relay passed on as pressed does not stay so when the lease ends, though
// the viewer does nothing more, nor when the viewer goes.
func TestAConsoleIsLeftWithNothingPressed(t *testing.T) {
	for name, ends := range map[string]func(*testServer, string, *websocket.Conn){
		"the lease ends":  func(ts *testServer, lease string, _ *websocket.Conn) { ts.hub.ReleaseRestHijack("w1", lease) },
		"the viewer goes": func(_ *testServer, _ string, viewer *websocket.Conn) { _ = viewer.CloseNow() },
	} {
		t.Run(name, func(t *testing.T) {
			ts, _, far, lease, viewer := relayed(t)
			send(t, viewer, keyDown)
			send(t, viewer, click)
			arrives(t, far, click)
			if far.has(keyUp) || far.has(clickEnds) {
				t.Fatal("let go too early")
			}
			ended := time.Now()
			ends(ts, lease, viewer)
			arrives(t, far, keyUp)
			arrives(t, far, clickEnds)
			// It is 0.1 s, and the rest is for a machine that is busy.
			if took := time.Since(ended); took > time.Second {
				t.Errorf("after %v", took)
			}
		})
	}
}

// Closing the page of a console whose picture stands still leaves nothing behind: not
// what reads from it, nor the connection to it.
func TestAPageOfAStillConsoleIsClosed(t *testing.T) {
	for name, close := range map[string]func(*websocket.Conn){
		"politely": func(viewer *websocket.Conn) { _ = viewer.Close(websocket.StatusNormalClosure, "") },
		"at once":  func(viewer *websocket.Conn) { _ = viewer.CloseNow() },
	} {
		t.Run(name, func(t *testing.T) {
			_, _, far, _, viewer := relayed(t)
			far.mu.Lock()
			far.still = true
			far.mu.Unlock()
			arrives(t, far, []byte("RFB 003.008\n\x01\x01"))
			started := time.Now()
			close(viewer)
			for what, over := range map[string]chan struct{}{"the reader": far.left, "the connection": far.hungUp} {
				select {
				case <-over:
				case <-time.After(5 * time.Second):
					t.Fatalf("%s is left behind", what)
				}
			}
			// The console has a second to close too, after which it is cut off.
			if took := time.Since(started); took > 3*time.Second {
				t.Errorf("it took %v", took)
			}
		})
	}
}
