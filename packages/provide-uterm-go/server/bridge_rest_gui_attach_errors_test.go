//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"google.golang.org/grpc"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"

	pb "github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc/gen/litevirt/v1"
)

// attachErrorServer seeds the targets and records the server log, so a test can
// assert that what the response leaves out is still written down server-side.
func attachErrorServer(t *testing.T, targets ...*graphical.Definition) (*testServer, *bytes.Buffer) {
	t.Helper()
	reg := graphical.NewInMemoryRegistry()
	for _, tgt := range targets {
		if err := reg.AddStatic(tgt); err != nil {
			t.Fatalf("seed target %s: %v", tgt.TargetID, err)
		}
	}
	var logs bytes.Buffer
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.GraphicalTargets = reg
		deps.Logger = slog.New(slog.NewTextHandler(&logs, nil))
	})
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", new("acme"))
	return ts, &logs
}

// assertAttachBody pins the whole body to the fixed text and checks that none
// of the internal detail reached it.
func assertAttachBody(t *testing.T, body string, want string, leaked ...string) {
	t.Helper()
	got := gtJSON(t, []byte(body))
	if len(got) != 1 || got["error"] != want {
		t.Fatalf("body = %s, want {\"error\": %q}", body, want)
	}
	for _, s := range leaked {
		if strings.Contains(body, s) {
			t.Fatalf("body leaks %q: %s", s, body)
		}
	}
}

// A stored target can come from a registry other than the validating in-memory one.
type storedConsole struct {
	graphical.Registry
	target graphical.Definition
}

func (s storedConsole) Get(scope graphical.Scope, id string) (*graphical.Definition, error) {
	if id != s.target.TargetID || !scope.Permits(s.target.TenantID) {
		return nil, nil
	}
	return s.target.Clone(), nil
}

func TestGUIAttachInvalidStoredEndpoint(t *testing.T) {
	data, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "gui_attach.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		InvalidEndpoint struct {
			Protocols []string
			Endpoints []string
			Status    int
			Error     string
		} `json:"invalid_endpoint"`
	}
	if err := json.Unmarshal(data, &corpus); err != nil {
		t.Fatal(err)
	}
	want := corpus.InvalidEndpoint
	if len(want.Protocols) == 0 || len(want.Endpoints) == 0 {
		t.Fatal("empty GUI attach corpus")
	}
	for _, protocol := range want.Protocols {
		for _, endpoint := range want.Endpoints {
			t.Run(protocol+"/"+endpoint, func(t *testing.T) {
				ts, _ := attachErrorServer(t)
				ts.srv.deps.GraphicalTargets = storedConsole{
					Registry: ts.srv.deps.GraphicalTargets,
					target: graphical.Definition{
						TargetID: "gt", TenantID: "acme", Protocol: protocol, Endpoint: &endpoint,
						Width: 64, Height: 48, Config: map[string]any{"vm_name": "vm1"},
					},
				}
				rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt"}`, tenantHeaders("admin", "acme"))
				if rec.Code != want.Status {
					t.Fatalf("status = %d, want %d", rec.Code, want.Status)
				}
				assertAttachBody(t, rec.Body.String(), want.Error)
			})
		}
	}
}

func TestGUIAttachRfbDialFailureDoesNotEchoTheSocketError(t *testing.T) {
	// Port 1 refuses instantly; the socket error names the address and port,
	// and the caller named only a target id.
	rfb := &graphical.Definition{
		TargetID: "gt-rfb", TenantID: "acme", Protocol: graphical.ProtocolRfb,
		Endpoint: strPtrLocal("127.0.0.1:1"), Width: 64, Height: 48,
	}
	ts, logs := attachErrorServer(t, rfb)
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-rfb"}`, tenantHeaders("admin", "acme"))
	if rec.Code != http.StatusBadGateway {
		t.Fatalf("status = %d %s", rec.Code, rec.Body.String())
	}
	assertAttachBody(t, rec.Body.String(), "rfb connect failed: the console did not accept a session",
		"127.0.0.1", ":1", "refused", "dial")
	if !strings.Contains(logs.String(), "gui_attach_rfb_failed") || strings.Contains(logs.String(), "gt-rfb") {
		t.Fatalf("dial failure missing or leaked a target id: %s", logs.String())
	}
}

func TestGUIAttachRfbMetadataRefusalIsFixedText(t *testing.T) {
	rfb := &graphical.Definition{
		TargetID: "gt-meta", TenantID: "acme", Protocol: graphical.ProtocolRfb,
		Endpoint: strPtrLocal("169.254.169.254:5900"), Width: 64, Height: 48,
	}
	ts, logs := attachErrorServer(t, rfb)
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-meta"}`, tenantHeaders("admin", "acme"))
	if rec.Code != http.StatusForbidden {
		t.Fatalf("status = %d %s", rec.Code, rec.Body.String())
	}
	assertAttachBody(t, rec.Body.String(), "invalid endpoint: the target's host is not an allowed destination",
		"169.254", "metadata")
	if !strings.Contains(logs.String(), "gui_attach_egress_blocked") || strings.Contains(logs.String(), "169.254.169.254") {
		t.Fatalf("egress refusal missing or leaked a host: %s", logs.String())
	}
}

func TestGUIAttachRfbEgressErrorDoesNotEchoTheGuardReason(t *testing.T) {
	// Whatever the guard fails with, the caller gets the fixed text: here a
	// resolver fault that names the host and a local path.
	rfb := &graphical.Definition{
		TargetID: "gt-rfb", TenantID: "acme", Protocol: graphical.ProtocolRfb,
		Endpoint: strPtrLocal("console.internal.example:5900"), Width: 64, Height: 48,
	}
	ts, logs := attachErrorServer(t, rfb)
	ts.srv.egress = NewEgressGuard(func(_ context.Context, host string) ([]string, error) {
		return nil, errors.New("resolver exploded for " + host + " at /etc/resolv.conf")
	}, nil)
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-rfb"}`, tenantHeaders("admin", "acme"))
	if rec.Code != http.StatusForbidden {
		t.Fatalf("status = %d %s", rec.Code, rec.Body.String())
	}
	assertAttachBody(t, rec.Body.String(), "invalid endpoint: the target's host is not an allowed destination",
		"console.internal", "resolv", "exploded")
	if !strings.Contains(logs.String(), "gui_attach_egress_blocked") || strings.Contains(logs.String(), "console.internal.example") {
		t.Fatalf("egress refusal missing or leaked a host: %s", logs.String())
	}
}

func TestGUIAttachLitevirtMetadataRefusalIsFixedText(t *testing.T) {
	// litevirt is this port's own protocol, but it answers through the same
	// attach route, so its egress refusal reads the same as rfb's.
	tgt := &graphical.Definition{
		TargetID: "gt-meta", TenantID: "acme", Protocol: graphical.ProtocolLitevirt,
		Endpoint: strPtrLocal("169.254.169.254:443"), Width: 64, Height: 48,
		Config: map[string]any{"vm_name": "vm1"},
	}
	ts, logs := attachErrorServer(t, tgt)
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-meta"}`, tenantHeaders("admin", "acme"))
	if rec.Code != http.StatusForbidden {
		t.Fatalf("status = %d %s", rec.Code, rec.Body.String())
	}
	assertAttachBody(t, rec.Body.String(), "invalid endpoint: the target's host is not an allowed destination",
		"169.254", "metadata")
	if !strings.Contains(logs.String(), "gui_attach_egress_blocked") || strings.Contains(logs.String(), "gt-meta") {
		t.Fatalf("egress refusal missing or leaked a target id: %s", logs.String())
	}
}

// garbageLitevirtServer answers ProxyVNC with something that is not RFB, so the
// handshake fails after the stream opened.
type garbageLitevirtServer struct {
	pb.UnimplementedLiteVirtServer
}

func (garbageLitevirtServer) ProxyVNC(stream grpc.BidiStreamingServer[pb.VNCData, pb.VNCData]) error {
	if err := stream.Send(&pb.VNCData{Data: []byte("HTTP/1.1 400 at 10.9.8.7\n")}); err != nil {
		return err
	}
	_, err := stream.Recv()
	return err
}

func insecureLitevirtTarget(endpoint string) *graphical.Definition {
	return &graphical.Definition{
		TargetID: "gt-lv", TenantID: "acme", Protocol: graphical.ProtocolLitevirt,
		Endpoint: strPtrLocal(endpoint), Width: 64, Height: 48,
		Config: map[string]any{"vm_name": "vm1", "insecure_no_tls": true},
	}
}

func TestGUIAttachLitevirtStreamFailureIsFixedText(t *testing.T) {
	// Nothing listens on port 1, so opening the ProxyVNC stream fails; the gRPC
	// error names the address and the transport's reason.
	ts, logs := attachErrorServer(t, insecureLitevirtTarget("127.0.0.1:1"))
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-lv"}`, tenantHeaders("admin", "acme"))
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("status = %d %s", rec.Code, rec.Body.String())
	}
	assertAttachBody(t, rec.Body.String(), "litevirt connect failed: the console did not accept a session",
		"127.0.0.1", "Unavailable", "refused", "rpc error")
	if !strings.Contains(logs.String(), "gui_attach_litevirt_failed") || strings.Contains(logs.String(), "gt-lv") {
		t.Fatalf("litevirt failure not logged: %s", logs.String())
	}
}

func TestGUIAttachLitevirtHandshakeFailureIsFixedText(t *testing.T) {
	lis, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	srv := grpc.NewServer()
	pb.RegisterLiteVirtServer(srv, garbageLitevirtServer{})
	go func() { _ = srv.Serve(lis) }()
	t.Cleanup(srv.Stop)

	ts, logs := attachErrorServer(t, insecureLitevirtTarget(lis.Addr().String()))
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"gt-lv"}`, tenantHeaders("admin", "acme"))
	if rec.Code != http.StatusBadGateway {
		t.Fatalf("status = %d %s", rec.Code, rec.Body.String())
	}
	assertAttachBody(t, rec.Body.String(), "gui handshake failed: the console did not complete the handshake",
		"HTTP", "10.9.8.7", "RFB")
	if !strings.Contains(logs.String(), "gui_attach_handshake_failed") || strings.Contains(logs.String(), "gt-lv") {
		t.Fatalf("handshake failure not logged: %s", logs.String())
	}
}

// A console that takes the connection and then says nothing holds an attach for the
// limit and no longer, whatever it speaks and however many addresses its host has.
func TestGUIAttachHasOneLimitForTheWholeHandshake(t *testing.T) {
	silent, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = silent.Close() })
	limit := attachLimit
	attachLimit = 100 * time.Millisecond
	t.Cleanup(func() { attachLimit = limit })
	if limit != 15*time.Second {
		t.Errorf("the limit is %v", limit)
	}

	rfb := &graphical.Definition{
		TargetID: "gt-rfb", TenantID: "acme", Protocol: graphical.ProtocolRfb,
		Endpoint: strPtrLocal(silent.Addr().String()), Width: 64, Height: 48,
	}
	ts, logs := attachErrorServer(t, rfb, insecureLitevirtTarget(silent.Addr().String()))
	for _, target := range []string{"gt-rfb", "gt-lv"} {
		started := time.Now()
		rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"`+target+`"}`, tenantHeaders("admin", "acme"))
		if waited := time.Since(started); waited < 100*time.Millisecond || waited > 5*time.Second {
			t.Errorf("%s: it waited for %v", target, waited)
		}
		if rec.Code != http.StatusBadGateway {
			t.Errorf("%s: status = %d", target, rec.Code)
		}
		assertAttachBody(t, rec.Body.String(), "gui handshake failed: the console did not complete the handshake", "127.0.0.1")
		if !strings.Contains(logs.String(), "gui_attach_timed_out") {
			t.Errorf("%s: it is not logged: %s", target, logs)
		}
		logs.Reset()
	}
}
