// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

package uterm_test

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net"
	"net/http"
	"runtime/pprof"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress/inmemory"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
)

// Label the goroutines started by each lifecycle. A package-wide count would
// also include unrelated tests. WriteTo triggers leak detection, so call it
// after the exercise returns and outside any synctest bubble. Debug level 2
// includes live goroutines too, whereas level 1 retains the labels we need.
func TestLifecycleLeaks(t *testing.T) {
	profile := pprof.Lookup("goroutineleak")
	if profile == nil {
		t.Fatal("Go 1.27 goroutineleak profile unavailable")
	}
	for _, tc := range []struct {
		name     string
		exercise func(*testing.T, context.Context)
	}{
		{"hijack", releaseHijack},
		{"session_reconnect", closeReconnectingSession},
		{"vnc", closeFramebufferReader},
		{"tunnel_close", closeTunnel},
		{"tunnel_intercepts", cancelPendingIntercepts},
	} {
		t.Run(tc.name, func(t *testing.T) {
			label := "uterm-lifecycle:" + t.Name()
			// Register this first so fixture cleanup runs before profiling.
			t.Cleanup(func() {
				var stacks bytes.Buffer
				if err := profile.WriteTo(&stacks, 1); err != nil {
					t.Fatal(err)
				}
				if bytes.Contains(stacks.Bytes(), []byte(label)) {
					t.Fatalf("leaked goroutine from %s:\n%s", tc.name, stacks.String())
				}
			})
			pprof.Do(t.Context(), pprof.Labels("lifecycle", label), func(ctx context.Context) {
				ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
				defer cancel()
				tc.exercise(t, ctx)
			})
		})
	}
}

// Signal when the paused worker actually evaluates the cancellation case in
// the gate's select, so cleanup cannot race ahead of the checkpoint.
type checkpointContext struct {
	context.Context
	waiting chan struct{}
}

func (c checkpointContext) Done() <-chan struct{} {
	select {
	case c.waiting <- struct{}{}:
	default:
	}
	return c.Context.Done()
}

func releaseHijack(t *testing.T, ctx context.Context) {
	worker := bridge.NewHijackable(nil)
	worker.StartWatchdog(bridge.WatchdogOptions{})
	worker.SetHijacked(true)
	waiting := make(chan struct{}, 1)
	resumed := make(chan error, 1)
	go func() { resumed <- worker.AwaitIfHijacked(checkpointContext{ctx, waiting}) }()
	select {
	case <-waiting:
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	worker.CleanupHijack()
	select {
	case err := <-resumed:
		if err != nil || worker.IsHijacked() {
			t.Fatalf("checkpoint after cleanup: %v, hijacked=%t", err, worker.IsHijacked())
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
}

// The first read loses the transport. Closing the session must interrupt
// reconnect backoff and join its reader without attempting another dial.
type lostTransport struct{ connected bool }

func (c *lostTransport) Connect(context.Context, string, int, transports.ConnectOptions) error {
	c.connected = true
	return nil
}
func (c *lostTransport) Disconnect(context.Context) error { c.connected = false; return nil }
func (*lostTransport) Send(context.Context, []byte) error { return transports.ErrConnectionClosed }
func (*lostTransport) Receive(context.Context, int, time.Duration) ([]byte, error) {
	return nil, io.EOF
}
func (c *lostTransport) IsConnected() bool { return c.connected }

func closeReconnectingSession(t *testing.T, ctx context.Context) {
	inner := new(lostTransport)
	sleeping := make(chan struct{})
	dials := 0
	rt := transports.NewReconnectingTransport(func() transports.ConnectionTransport {
		dials++
		return inner
	}, transports.ReconnectingOptions{
		Sleep: func(ctx context.Context, _ time.Duration) error {
			close(sleeping)
			<-ctx.Done()
			return ctx.Err()
		},
	})
	s := termsession.New(rt, func(ctx context.Context) error {
		return rt.Connect(ctx, "test", 1, transports.ConnectOptions{})
	}, termsession.Options{})
	if err := s.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	select {
	case <-sleeping:
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
	// A reconnecting reader must retain the lifecycle label even if it
	// installs additional profiling labels at startup.
	var live bytes.Buffer
	if err := pprof.Lookup("goroutine").WriteTo(&live, 1); err != nil {
		t.Fatal(err)
	}
	label, ok := pprof.Label(ctx, "lifecycle")
	found := false
	for _, stack := range bytes.Split(live.Bytes(), []byte("\n\n")) {
		if bytes.Contains(stack, []byte(label)) && bytes.Contains(stack, []byte("termsession.(*TransportSession).readerLoop")) {
			found = true
			break
		}
	}
	if !ok || !found {
		t.Error("session reader is missing the lifecycle label")
	}
	closed := make(chan error, 1)
	go func() { closed <- s.Close(ctx) }()
	select {
	case err := <-closed:
		if err != nil {
			t.Fatal(err)
		}
	case <-ctx.Done():
		t.Fatal("reader did not leave reconnect backoff")
	}
	select {
	case <-s.Done():
	default:
		t.Fatal("Close returned before the reader exited")
	}
	if s.IsConnected() || rt.Inner() != nil || inner.IsConnected() || dials != 1 {
		t.Fatalf("session or transport still connected, dials=%d", dials)
	}
}

func closeFramebufferReader(t *testing.T, ctx context.Context) {
	client, peer := net.Pipe()
	defer func() { _ = peer.Close() }()
	// RFB 3.8 with one security type, success, and an unnamed 1x1 desktop.
	hello := append([]byte("RFB 003.008\n"), 1, vnc.SecurityNone, 0, 0, 0, 0, 0, 1, 0, 1)
	hello = append(hello, make([]byte, 20)...)
	sent := make(chan error, 1)
	go func() { _, err := peer.Write(hello); sent <- err }()
	drained := make(chan error, 1)
	go func() { _, err := io.Copy(io.Discard, peer); drained <- err }()
	desktop, err := vnc.NewRFBClient(ctx, client)
	if err != nil {
		t.Fatal(err)
	}
	if err := <-sent; err != nil {
		t.Fatal(err)
	}
	// Keep the peer open so the client's own Close must unblock readLoop.
	closed := make(chan error, 1)
	go func() { closed <- desktop.Close() }()
	for _, ch := range []chan error{closed, drained} {
		select {
		case err := <-ch:
			if err != nil {
				t.Fatal(err)
			}
		case <-ctx.Done():
			t.Fatal("RFB shutdown stalled")
		}
	}
}

func cancelPendingIntercepts(t *testing.T, ctx context.Context) {
	gate := tunnelclient.NewInterceptGate(60, "forward")
	gate.SetEnabled(true)
	const count = 2
	pending := make(chan bool, count)
	results := make(chan tunnelclient.InterceptDecision, count)
	for i := range count {
		go func() { results <- gate.InspectRequest(ctx, fmt.Sprint(i), func(held bool) { pending <- held }) }()
	}
	for range count {
		select {
		case held := <-pending:
			if !held {
				t.Fatal("request not held")
			}
		case <-ctx.Done():
			t.Fatal(ctx.Err())
		}
	}
	if n := gate.CancelAll("drop"); n != count {
		t.Fatalf("cancelled %d requests", n)
	}
	for range count {
		select {
		case d := <-results:
			if d.Action != "drop" {
				t.Fatalf("decision = %q", d.Action)
			}
		case <-ctx.Done():
			t.Fatal(ctx.Err())
		}
	}
	if n := gate.PendingCount(); n != 0 {
		t.Fatalf("%d requests still pending", n)
	}
}

// Use an in-memory HTTP upgrade so the real tunnel close handshake and
// its background goroutine run without binding a TCP listener.
func closeTunnel(t *testing.T, ctx context.Context) {
	ended := make(chan error, 1)
	guard := inmemory.Webhook(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		peer, err := websocket.Accept(w, r, nil)
		if err != nil {
			ended <- err
			return
		}
		defer func() { _ = peer.CloseNow() }()
		frame := tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte("ready"), tunnelclient.FlagData)
		if err := peer.Write(ctx, websocket.MessageBinary, frame); err != nil {
			ended <- err
			return
		}
		_, _, err = peer.Read(ctx)
		ended <- err
	}))
	client := tunnelclient.NewGuardedClient("ws://127.0.0.1/tunnel/test", "", guard)
	if err := client.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = client.Close() }()
	frame, err := client.Recv(ctx)
	if err != nil || frame.Channel != tunnelclient.ChannelData || string(frame.Payload) != "ready" {
		t.Fatalf("tunnel frame=%v err=%v", frame, err)
	}
	if err := client.Close(); err != nil {
		t.Fatal(err)
	}
	if client.Connected() {
		t.Fatal("tunnel still connected")
	}
	select {
	case err := <-ended:
		if websocket.CloseStatus(err) != websocket.StatusNormalClosure {
			t.Fatalf("peer close=%v", err)
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
}
