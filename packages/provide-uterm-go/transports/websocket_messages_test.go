//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// peered is a transport connected to a peer that does what serve says.
func peered(t *testing.T, options WSOptions, serve func(context.Context, *websocket.Conn)) *WebSocketTransport {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if peer, err := websocket.Accept(w, r, nil); err == nil {
			defer func() { _ = peer.CloseNow() }()
			serve(r.Context(), peer)
		}
	}))
	t.Cleanup(server.Close)
	options.URL = "ws" + strings.TrimPrefix(server.URL, "http")
	transport := NewWebSocketTransport()
	if err := transport.Connect(t.Context(), "", 0, ConnectOptions{WS: options}); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = transport.Disconnect(context.WithoutCancel(t.Context())) })
	return transport
}

// Which bytes a message is, is up to the peer's dialect.
func TestWhatAMessageIsReadAs(t *testing.T) {
	const text, binary = "é═\u2603", "\x82\xff"
	for name, row := range map[string]struct {
		options WSOptions
		want    []string
	}{
		"nothing said": {WSOptions{}, []string{"\xe9??", binary}},
		"latin-1":      {WSOptions{TextFrames: TextLatin1}, []string{"\xe9??", binary}},
		"cp437":        {WSOptions{TextFrames: TextCP437}, []string{"\x82\xcd?", binary}},
		"text":         {WSOptions{TextFrames: TextUTF8, BinaryAsUTF8: true}, []string{text, "é\u00a0"}},
	} {
		var counted []int
		row.options.Received = func(bytes int) { counted = append(counted, bytes) }
		transport := peered(t, row.options, func(ctx context.Context, peer *websocket.Conn) {
			_ = peer.Write(ctx, websocket.MessageText, []byte(text))
			_ = peer.Write(ctx, websocket.MessageBinary, []byte(binary))
			_, _, _ = peer.Read(ctx)
		})
		var got []string
		for range row.want {
			data, err := transport.Receive(t.Context(), 1, 5*time.Second)
			if err != nil {
				t.Fatal(err)
			}
			got = append(got, string(data))
		}
		if !slices.Equal(got, row.want) || !slices.Equal(counted, []int{len(text), len(binary)}) {
			t.Errorf("%s: %q of %d bytes, want %q", name, got, counted, row.want)
		}
	}
}

// What is no UTF-8 is replaced: a text message with it would end the connection.
func TestATextMessageIsAlwaysText(t *testing.T) {
	came := make(chan string, 2)
	transport := peered(t, WSOptions{}, func(ctx context.Context, peer *websocket.Conn) {
		kind, data, _ := peer.Read(ctx)
		came <- kind.String() + " " + string(data)
	})
	if err := transport.Send(t.Context(), []byte("a\xffé")); err != nil {
		t.Fatal(err)
	}
	if got := <-came; got != "MessageText a\ufffdé" {
		t.Errorf("%q", got)
	}
}

// The peer hears that this was a goodbye, though it is being read from.
func TestTheEndIsSaidToThePeer(t *testing.T) {
	came := make(chan websocket.StatusCode, 1)
	transport := peered(t, WSOptions{}, func(ctx context.Context, peer *websocket.Conn) {
		_, _, err := peer.Read(ctx)
		came <- websocket.CloseStatus(err)
	})
	if err := transport.Disconnect(t.Context()); err != nil {
		t.Fatal(err)
	}
	if code := <-came; code != websocket.StatusNormalClosure {
		t.Errorf("the peer saw %v", code)
	}
}

// deaf is an address where a WebSocket is opened and nothing read afterwards.
func deaf(t *testing.T) string {
	t.Helper()
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		peer, err := websocket.Accept(w, r, nil)
		if err == nil {
			<-r.Context().Done()
			_ = peer.CloseNow()
		}
	}))
	listener, err := (&net.ListenConfig{}).Listen(t.Context(), "tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close(); server.CloseClientConnections(); server.Close() })
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			far, err := (&net.Dialer{}).DialContext(t.Context(), "tcp", server.Listener.Addr().String())
			if err != nil {
				return
			}
			go func() { _, _ = io.Copy(conn, far) }()
			go func() {
				// The request, and no more than that.
				request := make([]byte, 4096)
				n, _ := conn.Read(request)
				_, _ = far.Write(request[:n])
			}()
		}
	}()
	return "ws://" + listener.Addr().String()
}

func TestAPeerThatIsGoneIsNoticed(t *testing.T) {
	transport := NewWebSocketTransport()
	err := transport.Connect(t.Context(), "", 0, ConnectOptions{WS: WSOptions{
		URL: deaf(t), Asking: wsalive.Asking{Every: 10 * time.Millisecond, Within: 50 * time.Millisecond},
	}})
	if err != nil {
		t.Fatal(err)
	}
	_, err = transport.Receive(t.Context(), 1, 20*time.Second)
	var closed *TransportClosedError
	if !errors.As(err, &closed) {
		t.Fatal(err)
	}
	if end := closed.Close; end.Initiator != CloseLocal || end.Code == nil || *end.Code != 1011 || end.Reason != "keepalive ping timeout" {
		t.Errorf("%+v", end)
	}
}

func TestAPeerIsWaitedForNoLongerThanItsTimeToClose(t *testing.T) {
	transport := NewWebSocketTransport()
	if err := transport.Connect(t.Context(), "", 0, ConnectOptions{WS: WSOptions{URL: deaf(t), CloseTimeout: 50 * time.Millisecond}}); err != nil {
		t.Fatal(err)
	}
	began := time.Now()
	_ = transport.Disconnect(t.Context())
	if took := time.Since(began); took > 3*time.Second {
		t.Errorf("it took %s", took)
	}
}

// As the reference has it: a login is a name and a password, and nothing is dialled.
func TestHalfALoginIsNotDialled(t *testing.T) {
	err := NewWebSocketTransport().Connect(t.Context(), "", 0, ConnectOptions{WS: WSOptions{URL: "ws://token@127.0.0.1:1/s"}})
	var settings *SettingsError
	if !errors.As(err, &settings) || !strings.Contains(err.Error(), "without a password") || strings.Contains(err.Error(), "token") {
		t.Error(err)
	}
	for _, target := range []string{"ws://a:b@h/", "ws://a:@h/", "ws://h/", "ws://h/%zz"} {
		if halfALogin(target) {
			t.Error(target)
		}
	}
}

func TestAMessageIsTakenUpToAMegabyte(t *testing.T) {
	transport := peered(t, WSOptions{}, func(ctx context.Context, peer *websocket.Conn) {
		_ = peer.Write(ctx, websocket.MessageBinary, make([]byte, 1<<20))
		_ = peer.Write(ctx, websocket.MessageBinary, make([]byte, 1<<20+1))
		_, _, _ = peer.Read(ctx)
	})
	if data, err := transport.Receive(t.Context(), 1, 5*time.Second); err != nil || len(data) != 1<<20 {
		t.Fatalf("%d bytes, %v", len(data), err)
	}
	if data, err := transport.Receive(t.Context(), 1, 5*time.Second); !errors.Is(err, ErrConnectionClosed) {
		t.Errorf("%d bytes, %v", len(data), err)
	}
}
