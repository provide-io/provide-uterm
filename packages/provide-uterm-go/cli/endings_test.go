//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// A command that relays can always be ended, also while nobody takes what it relays: by
// whoever started it, and by the loss of its server.
const (
	untilFull = time.Second     // until everything on the way is full
	stopped   = 4 * time.Second // how long an end may take that somebody asked for: about three seconds
	lost      = 2 * time.Second // how long the loss of the server may take to end a command: about one
)

// relaying is a command that runs, and the server's end of its tunnel.
type relaying struct {
	*testing.T
	server *websocket.Conn
	stop   context.CancelFunc
	ended  chan error
}

// relay starts a command, which is given its server.
func relay(t *testing.T, run func(ctx context.Context, server string, out io.Writer) error) *relaying {
	t.Helper()
	opened, over := make(chan *websocket.Conn), make(chan struct{})
	f := newFakeTunnelServer(t, func(_ context.Context, c *websocket.Conn) {
		c.SetReadLimit(-1)
		opened <- c
		<-over
	})
	t.Cleanup(func() { close(over) })
	ctx, stop := context.WithCancel(t.Context())
	r := &relaying{T: t, stop: stop, ended: make(chan error, 1)}
	go func() { r.ended <- run(ctx, f.srv.URL, io.Discard) }()
	select {
	case r.server = <-opened:
	case err := <-r.ended:
		t.Fatalf("it did not start: %v", err)
	}
	return r
}

// frame is the next that the command sends.
func (r *relaying) frame() tunnelclient.Frame {
	r.Helper()
	ctx, cancel := context.WithTimeout(r.Context(), patience)
	defer cancel()
	_, message, err := r.server.Read(ctx)
	if err != nil {
		r.Fatal(err)
	}
	frame, _ := tunnelclient.DecodeFrame(message)
	return frame
}

// shown is what a program shows up to end.
func (r *relaying) shown(end string) string {
	r.Helper()
	text := ""
	for !strings.Contains(text, end) {
		if frame := r.frame(); frame.Channel == tunnelclient.ChannelData {
			text += string(frame.Payload)
		}
	}
	return text
}

func (r *relaying) say(channel byte, text []byte) error {
	return r.server.Write(r.Context(), websocket.MessageBinary, tunnelclient.EncodeFrame(channel, text, tunnelclient.FlagData))
}

// full says something again and again until nobody takes it for a while.
func full(t *testing.T, say func() error) {
	t.Helper()
	said := make(chan struct{})
	go func() {
		for say() == nil {
			said <- struct{}{}
		}
	}()
	for {
		select {
		case <-said:
		case <-time.After(untilFull):
			return
		}
	}
}

// ends ends the command, in one of the two ways, and sees that it takes no longer than it may.
func (r *relaying) ends(way string) {
	r.Helper()
	most, want := stopped, "<nil>"
	if way == "lost" {
		most, want = lost, "the server has ended the tunnel"
		_ = r.server.CloseNow()
	} else {
		r.stop()
	}
	began := time.Now()
	select {
	case err := <-r.ended:
		if fmt.Sprint(err) != want {
			r.Errorf("%s: it ends with %v", way, err)
		}
		if took := time.Since(began); took > most {
			r.Errorf("%s: it took %s", way, took)
		}
	case <-time.After(3 * patience):
		r.Errorf("%s: it goes on", way)
	}
}

func bothWays(t *testing.T, test func(t *testing.T, way string)) {
	for _, way := range []string{"stopped", "lost"} {
		t.Run(way, func(t *testing.T) {
			t.Parallel()
			test(t, way)
		})
	}
}

// shares is `uterm share` of a program for the shell.
func shares(t *testing.T, script string) *relaying {
	t.Helper()
	return relay(t, func(ctx context.Context, server string, out io.Writer) error {
		return runShare(ctx, shareOptions{Server: server, Cmd: []string{"/bin/sh", "-c", script}}, out)
	})
}

func processOf(t *testing.T, shown string) int {
	t.Helper()
	pid, err := strconv.Atoi(strings.TrimSpace(shown))
	if err != nil {
		t.Fatal(err)
	}
	return pid
}

func TestNobodyTakesWhatTheProgramShows(t *testing.T) {
	bothWays(t, func(t *testing.T, way string) {
		r := shares(t, "echo $$; read go; exec cat /dev/zero")
		pid := processOf(t, r.shown("\n"))
		if err := r.say(tunnelclient.ChannelData, []byte("go\n")); err != nil {
			t.Fatal(err)
		}
		time.Sleep(untilFull)
		if err := syscall.Kill(pid, 0); err != nil {
			t.Fatalf("the program is gone: %v", err)
		}
		r.ends(way)
		if syscall.Kill(pid, 0) == nil {
			t.Error("the program goes on")
		}
	})
}

func TestTheProgramTakesNothingThatIsTyped(t *testing.T) {
	bothWays(t, func(t *testing.T, way string) {
		// A terminal that puts lines together throws away what is too much for one.
		r := shares(t, "stty raw -echo; echo ready; exec sleep 60")
		r.shown("ready")
		typed := make([]byte, 1<<14)
		full(t, func() error { return r.say(tunnelclient.ChannelData, typed) })
		r.ends(way)
	})
}

// Also when it takes its time.
func TestWhatTheProgramSaysLastIsSent(t *testing.T) {
	r := shares(t, "trap 'sleep 0.3; echo bye; exit' HUP; echo ready; while :; do sleep 0.1; done")
	r.shown("ready")
	r.stop()
	r.shown("bye")
	for !r.frame().IsEOF() { //nolint:revive // up to the end
	}
	if err := <-r.ended; err != nil {
		t.Error(err)
	}
}

func TestTheProgramDoesNotWantToEnd(t *testing.T) {
	r := shares(t, "trap '' HUP; echo $$; while :; do sleep 0.1; done")
	pid := processOf(t, r.shown("\n"))
	r.ends("stopped")
	if syscall.Kill(pid, 0) == nil {
		t.Error("the program goes on")
	}
}

// tunnels is `uterm tunnel` with a connection to its port.
func tunnels(t *testing.T) (*relaying, net.Conn) {
	t.Helper()
	port := freePort(t)
	r := relay(t, func(ctx context.Context, server string, out io.Writer) error {
		return runTunnel(ctx, tunnelOptions{Server: server, Port: port}, out)
	})
	r.frame() // the channel is opened
	address := net.JoinHostPort("127.0.0.1", strconv.Itoa(port))
	for {
		if local, err := net.Dial("tcp", address); err == nil {
			t.Cleanup(func() { _ = local.Close() })
			return r, local
		}
		if t.Context().Err() != nil {
			t.Fatal("nobody listens")
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func TestNobodyTakesWhatComesFromAPort(t *testing.T) {
	bothWays(t, func(t *testing.T, way string) {
		r, local := tunnels(t)
		much := make([]byte, 1<<16)
		full(t, func() error { _, err := local.Write(much); return err })
		r.ends(way)
	})
}

func TestNobodyTakesWhatGoesToAPort(t *testing.T) {
	bothWays(t, func(t *testing.T, way string) {
		r, local := tunnels(t)
		if _, err := local.Write([]byte("x")); err != nil {
			t.Fatal(err)
		}
		r.frame() // its turn has come
		much := make([]byte, 1<<16)
		full(t, func() error { return r.say(tunnelclient.ChannelTCP, much) })
		r.ends(way)
	})
}

// inspects is `uterm inspect` of a server that answers nothing in particular, at address.
func inspects(t *testing.T) (r *relaying, address string) {
	t.Helper()
	target := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) }))
	t.Cleanup(target.Close)
	port, listen := target.Listener.Addr().(*net.TCPAddr).Port, freePort(t)
	r = relay(t, func(ctx context.Context, server string, out io.Writer) error {
		return runInspect(ctx, inspectOptions{Server: server, Port: port, ListenPort: listen, InterceptTimeout: 30}, out, io.Discard)
	})
	r.frame()
	r.frame() // the channel, and how it is set
	return r, fmt.Sprintf("http://127.0.0.1:%d/", listen)
}

// askMuch sends that many requests that are too much for what is on the way, and returns once
// nothing more is taken. They end when ctx does, or are answered.
func askMuch(ctx context.Context, t *testing.T, address string, many int) (over *sync.WaitGroup) {
	t.Helper()
	body, answered := strings.Repeat("x", 200_000), atomic.Int64{}
	over = &sync.WaitGroup{}
	for range many {
		over.Go(func() {
			request, _ := http.NewRequestWithContext(ctx, http.MethodPost, address, strings.NewReader(body))
			if response, err := http.DefaultClient.Do(request); err == nil {
				_ = response.Body.Close()
				answered.Add(1)
			}
		})
	}
	time.Sleep(untilFull)
	if n := answered.Load(); n == int64(many) {
		t.Fatal("all of it was taken")
	}
	return over
}

func TestNobodyTakesWhatIsToldOfRequests(t *testing.T) {
	bothWays(t, func(t *testing.T, way string) {
		r, address := inspects(t)
		askMuch(t.Context(), t, address, 40)
		r.ends(way)
	})
}

// Whoever asks may give up while others are told of it. That is no end of the tunnel.
func TestARequestIsGivenUpWhileItIsToldOf(t *testing.T) {
	r, address := inspects(t)
	asking, giveUp := context.WithCancel(t.Context())
	over := askMuch(asking, t, address, 40)
	giveUp()
	over.Wait()
	time.Sleep(untilFull / 4) // until inspect has seen that they are gone
	go func() {
		if response, err := http.Post(address+"last", "text/plain", nil); err == nil { //nolint:noctx // it ends with the command
			_ = response.Body.Close()
		}
	}()
	for !strings.Contains(string(r.frame().Payload), "/last") { //nolint:revive // up to the last
	}
	r.ends("stopped")
}

// stops ends a command that has no server of its own.
func stops(t *testing.T, stop func(), ended <-chan error) {
	t.Helper()
	began := time.Now()
	stop()
	select {
	case err := <-ended:
		if took := time.Since(began); err != nil || took > stopped {
			t.Errorf("it ends with %v after %s", err, took)
		}
	case <-time.After(3 * patience):
		t.Error("it goes on")
	}
}

// proxying is `uterm proxy` with a browser at one end and a host at the other.
func proxying(t *testing.T) (browser *websocket.Conn, host net.Conn, stop func(), ended <-chan error) {
	t.Helper()
	remote, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = remote.Close() }()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	ctx, stop := context.WithCancel(t.Context())
	over := make(chan error, 1)
	go func() {
		over <- serveProxy(ctx, ln, proxyHandler(proxyOptions{
			Host: "127.0.0.1", BBSPort: remote.Addr().(*net.TCPAddr).Port, Path: "/", Transport: "telnet",
		}))
	}()
	browser, _, err = websocket.Dial(t.Context(), "ws://"+ln.Addr().String()+"/", nil)
	if err != nil {
		t.Fatal(err)
	}
	if host, err = remote.Accept(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = host.Close() })
	return browser, host, stop, over
}

func TestABrowserTakesNothingOfARemoteHost(t *testing.T) {
	t.Parallel()
	_, host, stop, ended := proxying(t)
	much := make([]byte, 1<<16)
	full(t, func() error { _, err := host.Write(much); return err })
	stops(t, stop, ended)
}

func TestARemoteHostTakesNothingOfABrowser(t *testing.T) {
	t.Parallel()
	browser, _, stop, ended := proxying(t)
	much := make([]byte, 1<<14)
	full(t, func() error { return browser.Write(t.Context(), websocket.MessageBinary, much) })
	stops(t, stop, ended)
}

func TestATelnetClientTakesNothingOfAServer(t *testing.T) {
	t.Parallel()
	opened, over := make(chan *websocket.Conn), make(chan struct{})
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		c, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer c.CloseNow() //nolint:errcheck // test cleanup
		opened <- c
		<-over
	}))
	defer upstream.Close()
	defer close(over)
	port := freePort(t)
	ctx, stop := context.WithCancel(t.Context())
	ended := make(chan error, 1)
	go func() {
		ended <- runListen(ctx, listenOptions{
			WSURL: "ws" + strings.TrimPrefix(upstream.URL, "http"), Bind: "127.0.0.1", Port: port, ColorMode: "passthrough", TextEncoding: "latin-1",
		}, io.Discard)
	}()
	var client net.Conn
	for err := error(io.EOF); err != nil; {
		client, err = net.Dial("tcp", net.JoinHostPort("127.0.0.1", strconv.Itoa(port)))
	}
	defer func() { _ = client.Close() }()
	server := <-opened
	much := make([]byte, 1<<16)
	full(t, func() error { return server.Write(t.Context(), websocket.MessageBinary, much) })
	stops(t, stop, ended)
}
