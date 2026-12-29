//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/grpc"
	"google.golang.org/grpc/metadata"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
	pb "github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc/gen/litevirt/v1"
)

// authority is a certificate for 127.0.0.1 and example.com, and who vouches for it.
func authority(t *testing.T) (*tls.Config, *x509.CertPool) {
	t.Helper()
	server := httptest.NewTLSServer(http.NotFoundHandler())
	defer server.Close()
	vouches := x509.NewCertPool()
	vouches.AddCert(server.Certificate())
	return &tls.Config{Certificates: server.TLS.Certificates, MinVersion: tls.VersionTLS12}, vouches
}

// startConsole is an RFB console, secured if with says how, which each connection to is
// handed over to serve.
func startConsole(t *testing.T, with *tls.Config, serve func(net.Conn)) string {
	t.Helper()
	listener, err := (&net.ListenConfig{}).Listen(t.Context(), "tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = listener.Close() })
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			if with != nil {
				conn = tls.Server(conn, with)
			}
			go func() {
				defer func() { _ = conn.Close() }()
				serve(conn)
			}()
		}
	}()
	return listener.Addr().String()
}

func trusts(t *testing.T, roots *x509.CertPool) {
	t.Helper()
	before := consoleRoots
	t.Cleanup(func() { consoleRoots = before })
	consoleRoots = roots
}

func rfbTarget(endpoint string, config map[string]any) *graphical.Definition {
	return &graphical.Definition{
		TargetID: "vm", TenantID: "acme", Protocol: graphical.ProtocolRfb, Endpoint: &endpoint, Width: 64, Height: 48, Config: config,
	}
}

// A person at the VNC socket sees and drives an rfb console, secured if the target says
// so. When they go, the console hears that nothing is pressed any more.
func TestAPersonDrivesAnRfbConsole(t *testing.T) {
	secured, vouches := authority(t)
	hello := []byte("RFB 003.008\n\x01\x01")
	for _, row := range []struct {
		name   string
		with   *tls.Config
		roots  *x509.CertPool
		config map[string]any
		opens  bool
	}{
		{"plain", nil, nil, nil, true},
		{"secured, and known", secured, vouches, map[string]any{"tls": true}, true},
		{"secured, by anybody", secured, x509.NewCertPool(), map[string]any{"tls": true, "tls_insecure": true}, true},
		{"secured, by somebody unknown", secured, x509.NewCertPool(), map[string]any{"tls": true}, false},
		{"plain, where secured was asked for", nil, vouches, map[string]any{"tls": true, "connect_timeout_s": 0.2}, false},
	} {
		heard := make(chan []byte, 1)
		address := startConsole(t, row.with, func(conn net.Conn) {
			if _, err := conn.Write([]byte("RFB 003.008\n")); err != nil {
				heard <- nil
				return
			}
			all, _ := io.ReadAll(conn)
			heard <- all
		})
		trusts(t, row.roots)
		ts, lease := humanVncServer(t, rfbTarget(address, row.config))
		base, stop := wsServer(t, ts)
		header := http.Header{}
		for name, value := range tenantHeaders("admin", "acme") {
			header.Set(name, value)
		}
		viewer, _, err := websocket.Dial(t.Context(), base+vncPath("w1", lease, "vm"), &websocket.DialOptions{HTTPHeader: header})
		if err != nil {
			t.Fatal(err)
		}
		_, shown, err := viewer.Read(t.Context())
		if !row.opens {
			if ended := (websocket.CloseError{}); !errors.As(err, &ended) || ended.Code != 1013 || ended.Reason != vncNoUpstream {
				t.Errorf("%s: %q, %v", row.name, shown, err)
			}
			if all := <-heard; bytes.Contains(all, []byte("RFB")) {
				t.Errorf("%s: the console was spoken to: %q", row.name, all)
			}
			stop()
			continue
		}
		if err != nil || string(shown) != "RFB 003.008\n" {
			t.Fatalf("%s: %q, %v", row.name, shown, err)
		}
		send(t, viewer, hello)
		send(t, viewer, keyDown)
		_ = viewer.Close(websocket.StatusNormalClosure, "")
		if all, want := <-heard, bytes.Join([][]byte{hello, keyDown, keyUp}, nil); !bytes.Equal(all, want) {
			t.Errorf("%s: the console heard %v, want %v", row.name, all, want)
		}
		stop()
	}
}

// An attach goes the same way.
func TestAnAttachSecuresAnRfbConsoleThatAsksForIt(t *testing.T) {
	secured, vouches := authority(t)
	address := startConsole(t, secured, func(conn net.Conn) { _ = shakesHands(conn) })
	for name, row := range map[string]struct {
		roots  *x509.CertPool
		status int
	}{
		"known": {vouches, http.StatusOK}, "unknown": {x509.NewCertPool(), http.StatusBadGateway},
	} {
		trusts(t, row.roots)
		ts, logs := attachErrorServer(t, rfbTarget(address, map[string]any{"tls": true}))
		rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"vm"}`, tenantHeaders("admin", "acme"))
		if rec.Code != row.status || strings.Contains(rec.Body.String(), "certificate") {
			t.Errorf("%s: %d %s", name, rec.Code, rec.Body)
		}
		if refused := strings.Contains(logs.String(), "gui_attach_rfb_failed"); refused != (row.status != http.StatusOK) {
			t.Errorf("%s: %s", name, logs)
		}
	}
}

// A litevirt host at an IPv6 address is asked for by its address in brackets.
func TestALitevirtHostIsAskedForByItsEndpoint(t *testing.T) {
	before := dialConsole
	t.Cleanup(func() { dialConsole = before })
	for _, endpoint := range []string{"[::1]:9443", "127.0.0.1:9443"} {
		listener, err := (&net.ListenConfig{}).Listen(t.Context(), "tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		dialConsole = func(ctx context.Context, network, _ string) (net.Conn, error) {
			return before(ctx, network, listener.Addr().String())
		}
		asked := make(chan string, 1)
		machines := grpc.NewServer(grpc.UnknownServiceHandler(func(_ any, stream grpc.ServerStream) error {
			said, _ := metadata.FromIncomingContext(stream.Context())
			asked <- strings.Join(said.Get(":authority"), " ")
			return nil
		}))
		defer machines.Stop()
		go func() { _ = machines.Serve(listener) }()
		console, refused := humanVncDial(t.Context(), newTestServer(t, nil).srv, litevirtTarget("vm", "acme", endpoint))
		if refused != nil {
			t.Fatal(refused)
		}
		if got := <-asked; got != endpoint {
			t.Errorf("asked for %q, want %q", got, endpoint)
		}
		_ = console.Close()
	}
}

// A person waits no longer for a console than whoever attaches one.
func TestAPersonWaitsForAConsoleForAWhile(t *testing.T) {
	limit, before := attachLimit, humanVncDial
	attachLimit = 10 * time.Millisecond
	t.Cleanup(func() { attachLimit, humanVncDial = limit, before })
	humanVncDial = func(ctx context.Context, _ *Server, _ *graphical.Definition) (vnc.HumanConsole, *consoleRefusal) {
		<-ctx.Done()
		return nil, &consoleRefusal{http.StatusBadGateway, ctx.Err().Error()}
	}
	ts, lease := humanVncServer(t, litevirtTarget("gt-lv", "acme", "127.0.0.1:1"))
	base, stop := wsServer(t, ts)
	defer stop()
	code, reason := endOfVnc(t, base, vncPath("w1", lease, "gt-lv"), tenantHeaders("admin", "acme"))
	if code != int(websocket.StatusTryAgainLater) || reason != vncNoUpstream {
		t.Errorf("%d %q", code, reason)
	}
}

// The connection to litevirt ends with the console that was opened over it.
func TestAPersonsLitevirtConsoleHasItsOwnConnection(t *testing.T) {
	ts := newTestServer(t, nil)
	console, refused := humanVncDial(t.Context(), ts.srv, litevirtTarget("vm", "acme", "127.0.0.1:1"))
	if console != nil || refused == nil {
		t.Errorf("nobody is there: %v, %v", console, refused)
	}
	listener, err := (&net.ListenConfig{}).Listen(t.Context(), "tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	machines := grpc.NewServer()
	defer machines.Stop()
	pb.RegisterLiteVirtServer(machines, pb.UnimplementedLiteVirtServer{})
	go func() { _ = machines.Serve(listener) }()
	console, refused = humanVncDial(t.Context(), ts.srv, litevirtTarget("vm", "acme", listener.Addr().String()))
	if refused != nil {
		t.Fatal(refused)
	}
	if _, err := console.Read(make([]byte, 1)); err == nil {
		t.Error("litevirt has no such console, and shows it")
	}
	if first, again := console.Close(), console.Close(); first != nil || again == nil {
		t.Errorf("closed: %v, and again: %v", first, again)
	}
}
