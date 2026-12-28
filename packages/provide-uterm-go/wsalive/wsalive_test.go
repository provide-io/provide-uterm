//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package wsalive_test

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// with is a connection to a peer that does what serve says.
func with(t *testing.T, serve func(context.Context, *websocket.Conn)) *websocket.Conn {
	t.Helper()
	return withOptions(t, nil, serve)
}

func withOptions(t *testing.T, opts *websocket.DialOptions, serve func(context.Context, *websocket.Conn)) *websocket.Conn {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if peer, err := websocket.Accept(w, r, nil); err == nil {
			defer func() { _ = peer.CloseNow() }()
			serve(r.Context(), peer)
		}
	}))
	t.Cleanup(server.Close)
	conn, _, err := websocket.Dial(t.Context(), server.URL, opts)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = conn.CloseNow() })
	return conn
}

func TestUsualIsWhatTheReferenceAsks(t *testing.T) {
	want := wsalive.Asking{Every: defaults.WSPingInterval * time.Second, Within: defaults.WSPingTimeout * time.Second}
	if got := wsalive.Usual(); got != want || got.Every != 20*time.Second {
		t.Errorf("%+v", got)
	}
}

func TestValidMessageLimit(t *testing.T) {
	const maxBytes = 16 << 20
	for _, tc := range []struct {
		bytes int
		valid bool
	}{
		{-1, false}, {0, false}, {1, true},
		{wsalive.DefaultMaxMessageBytes, true},
		{maxBytes, true}, {maxBytes + 1, false},
	} {
		if got := wsalive.ValidMessageLimit(tc.bytes); got != tc.valid {
			t.Errorf("ValidMessageLimit(%d) = %t, want %t", tc.bytes, got, tc.valid)
		}
	}
}

// Whoever answers may be silent for as long as it likes, and is heard afterwards.
func TestASilentPeerThatAnswersKeepsItsConnection(t *testing.T) {
	const every = 20 * time.Millisecond
	// Let the peer speak only once the reader has seen repeated keepalive replies.
	answered := make(chan struct{})
	pongs := 0
	opts := &websocket.DialOptions{OnPongReceived: func(context.Context, []byte) {
		pongs++
		if pongs == 10 {
			close(answered)
		}
	}}
	conn := withOptions(t, opts, func(ctx context.Context, peer *websocket.Conn) {
		listening := peer.CloseRead(ctx) // answers what it is asked
		select {
		case <-answered:
		case <-listening.Done():
			return
		}
		for _, said := range []string{"one", "two", "three"} {
			if err := peer.Write(ctx, websocket.MessageText, []byte(said)); err != nil {
				return
			}
		}
		<-listening.Done()
	})
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	asking := wsalive.Asking{Every: every, Within: 5 * time.Second}
	if _, data, err := asking.Read(ctx, conn); err != nil || string(data) != "one" {
		t.Fatalf("%q, %v", data, err)
	}
	if _, data, err := wsalive.Read(ctx, conn); err != nil || string(data) != "two" {
		t.Fatalf("%q, %v", data, err)
	}
	_, message, err := asking.Reader(ctx, conn)
	if err != nil {
		t.Fatal(err)
	}
	if data, err := io.ReadAll(message); err != nil || string(data) != "three" {
		t.Fatalf("%q, %v", data, err)
	}
}

// Whoever does not answer is told that this is the end, as the reference tells it, and the
// reader why.
func TestAPeerThatDoesNotAnswerIsGivenUp(t *testing.T) {
	told := make(chan websocket.CloseError, 1)
	conn := with(t, func(ctx context.Context, peer *websocket.Conn) {
		time.Sleep(300 * time.Millisecond) // reads nothing, so answers nothing
		_, _, err := peer.Read(ctx)
		var end websocket.CloseError
		_ = errors.As(err, &end)
		told <- end
	})
	asking := wsalive.Asking{Every: 10 * time.Millisecond, Within: 50 * time.Millisecond}
	if _, data, err := asking.Read(t.Context(), conn); !errors.Is(err, wsalive.ErrUnanswered) {
		t.Fatalf("%q, %v", data, err)
	}
	if end := <-told; end.Code != websocket.StatusInternalError || end.Reason != "keepalive ping timeout" {
		t.Errorf("the peer was told %v", end)
	}
}

// A message that comes in place of the answer keeps the connection as well.
func TestWhoSpeaksNeedNotAnswer(t *testing.T) {
	conn := with(t, func(ctx context.Context, peer *websocket.Conn) {
		for range 5 {
			time.Sleep(60 * time.Millisecond)
			_ = peer.Write(ctx, websocket.MessageText, []byte("x"))
		}
		<-ctx.Done()
	})
	asking := wsalive.Asking{Every: 30 * time.Millisecond, Within: 100 * time.Millisecond}
	for range 5 {
		if _, _, err := asking.Read(t.Context(), conn); err != nil {
			t.Fatal(err)
		}
	}
	// What was asked and not answered meanwhile is over, too.
	time.Sleep(150 * time.Millisecond)
	if err := conn.Write(t.Context(), websocket.MessageText, []byte("x")); err != nil {
		t.Error(err)
	}
}

func TestAnEndOfItsOwnIsNoMissingAnswer(t *testing.T) {
	conn := with(t, func(_ context.Context, peer *websocket.Conn) { _ = peer.Close(4001, "enough") })
	if _, _, err := wsalive.Read(t.Context(), conn); websocket.CloseStatus(err) != 4001 || errors.Is(err, wsalive.ErrUnanswered) {
		t.Error(err)
	}
}
