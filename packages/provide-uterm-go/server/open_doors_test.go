//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// leaseUses is what a request that uses a lease has for a body, and nil what one reads.
var leaseUses = map[string]map[string]any{
	"acquire":                       {"lease_s": 600},
	"heartbeat":                     {"lease_s": 600},
	"send":                          {"keys": "x"},
	"step":                          {},
	"gui/click":                     {"x": 1, "y": 1},
	"gui/click with no such button": {"button": "x"},
	"gui/type":                      {"text": "x"},
	"gui/key":                       {"key_name": "Enter"},
	"gui/drag":                      {"start_x": 1, "start_y": 1, "end_x": 2, "end_y": 2},
	"snapshot?wait_ms=50":           nil,
	"events":                        nil,
	"gui/screenshot":                nil,
}

type leaseStep struct {
	How string
	By  *struct {
		Subject, Role, Tenant string
		EndsInS               int64 `json:"ends_in_s"`
		Link                  *string
	}
	Status int
	LastsS *float64 `json:"lasts_s"`
}

// TestWithdrawnLeaseCorpus replays until when a lease lasts that is used with other
// sign-ins than the one that took it.
func TestWithdrawnLeaseCorpus(t *testing.T) {
	var cases []struct {
		Name  string
		Steps []leaseStep
	}
	decodeCorpus(t, "withdrawn", "leases", &cases)
	if len(cases) < 17 {
		t.Fatalf("%d cases", len(cases))
	}
	for _, row := range cases {
		t.Run(row.Name, func(t *testing.T) { leaseCase(t, row.Steps) })
	}
}

func leaseCase(t *testing.T, steps []leaseStep) {
	secret := "not-a-secret-only-for-this-corpus-xx" // pragma: allowlist secret
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		cfg.Auth.Mode, cfg.Auth.JWTAlgorithms, cfg.Auth.JWTPublicKeyPEM = "jwt", []string{"HS256"}, &secret
		cfg.Auth.ClockSkewSeconds = 0
		deps.Auth = serverauth.NewLocalIdentityProvider(&cfg.Auth, deps.APIKeys, nil)
	})
	ts.setupWorker(t, "s1")
	ts.reg.add("s1", "alice", "operator")
	ts.reg.inTenant("s1", new("acme"))
	ts.hub.Registry.Get("s1").GraphicalSession = gui.NewMemoryGraphicalSession(9, 9)
	ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{ControlTokenHash: tunnel.HashToken("drive"), ExpiresAt: farFuture})
	now, lease := time.Now().Unix(), ""
	for _, step := range steps {
		if step.By == nil {
			ts.srv.deps.TunnelStore.DeleteToken("s1")
			ts.srv.visits.SessionChanged("s1")
		} else {
			token, err := jwt.NewWithClaims(jwt.SigningMethodHS256, jwt.MapClaims{
				"sub": step.By.Subject, "roles": []string{step.By.Role}, "tenant_id": step.By.Tenant, "scope": "*",
				"iss": ts.srv.cfg.Auth.JWTIssuer, "aud": ts.srv.cfg.Auth.JWTAudience, "exp": now + step.By.EndsInS,
			}).SignedString([]byte(secret))
			if err != nil {
				t.Fatal(err)
			}
			headers := map[string]string{"Authorization": "Bearer " + token}
			if step.By.Link != nil {
				headers["Cookie"] = "uterm_tunnel_s1=" + *step.By.Link
			}
			uses, known := leaseUses[step.How]
			if !known {
				t.Fatalf("how is %q done", step.How)
			}
			method, body := "GET", ""
			if uses != nil {
				said, _ := json.Marshal(uses)
				method, body = "POST", string(said)
			}
			path := strings.TrimSuffix(step.How, " with no such button")
			if step.How != "acquire" {
				path = lease + "/" + path
			}
			rec := ts.do(method, "/worker/s1/hijack/"+path, body, headers)
			if rec.Code != step.Status {
				t.Errorf("%s: %d %s, want %d", step.How, rec.Code, rec.Body, step.Status)
			}
			if step.How == "acquire" {
				lease, _ = decode(t, rec.Body.Bytes())["hijack_id"].(string)
			}
		}
		var lasts *float64
		for _, visit := range ts.srv.visits.Of("s1") {
			if visit.Door != withdrawal.Lease {
				continue
			}
			if ts.srv.visits.Settle(visit); visit.End() == nil {
				lasts = new(*visit.Held().Principal.SignedInUntil - float64(now))
			}
		}
		if (lasts == nil) != (step.LastsS == nil) || lasts != nil && *lasts != *step.LastsS {
			t.Errorf("%s: lasts %v, want %v", step.How, lasts, step.LastsS)
		}
	}
}

// TestALeaseEndsWithAWorkerThatHearsNothing: its lease ends all the same, and what is
// left of older ones is not looked after for ever.
func TestALeaseEndsWithAWorkerThatHearsNothing(t *testing.T) {
	var log bytes.Buffer
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Logger = slog.New(slog.NewTextHandler(&log, nil))
	})
	ts.reg.add("w1", "admin1", "public")
	if _, err := ts.hub.RegisterWorker(t.Context(), "w1", &resumeFailWorker{}); err != nil {
		t.Fatal(err)
	}
	if _, _, err := ts.hub.SetInputMode(t.Context(), "w1", hub.InputModeHijack); err != nil {
		t.Fatal(err)
	}
	ts.hub.ReleaseRestHijack("w1", acquireLease(t, ts, "w1", adminHeaders()))
	acquireLease(t, ts, "w1", adminHeaders())
	leases := ts.srv.visits.Of("w1")
	if len(leases) != 1 {
		t.Fatalf("%d leases", len(leases))
	}
	leases[0].Finish(withdrawal.AccessChanged)
	<-leases[0].Over()
	if ts.hub.CheckHijackValid("w1", leases[0].Held().LeaseID) || !strings.Contains(log.String(), "lease_end_failed") {
		t.Errorf("still held, or nothing said: %s", log.String())
	}
}

// TestNothingIsLeftOpenAtTheEnd: whatever is still open is over with the server.
func TestNothingIsLeftOpenAtTheEnd(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.setupWorker(t, "w1")
	acquireLease(t, ts, "w1", adminHeaders())
	ts.srv.Shutdown()
	if left := ts.srv.visits.All(); len(left) != 0 {
		t.Errorf("%d are open", len(left))
	}
}

// goneOnceRead has the tokens of a tunnel gone once somebody was let in with them.
type goneOnceRead struct{ tunnel.Store }

func (s goneOnceRead) GetToken(id string) (tunnel.TokenRecord, bool) {
	defer s.DeleteToken(id)
	return s.Store.GetToken(id)
}

// TestATunnelEndsWhileItsAgentComes: they are told why at once, and there is no worker.
func TestATunnelEndsWhileItsAgentComes(t *testing.T) {
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.TunnelStore = goneOnceRead{tunnel.NewMemStore()}
	})
	ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{WorkerTokenHash: tunnel.HashToken("run"), ExpiresAt: farFuture})
	base, stop := wsServer(t, ts)
	defer stop()
	agent := dialWatcher(t, t.Context(), base+"/tunnel/s1", http.Header{"Authorization": {"Bearer run"}})
	if end := agent.waitClose(t); int(end.Code) != withdrawal.TunnelEnded.Code || ts.hub.Registry.Get("s1") != nil {
		t.Errorf("%d %s", end.Code, end.Reason)
	}
}

// TestAConsoleEndsWhileItIsReached: whoever waits for the machine is told why they get
// none, and nobody goes on trying to reach it.
func TestAConsoleEndsWhileItIsReached(t *testing.T) {
	ts := attachTestServer(t, litevirtTarget("gt-lv", "acme", "127.0.0.1:1"))
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", new("acme"))
	lease := acquireLease(t, ts, "w1", tenantHeaders("admin", "acme"))
	before := humanVncDial
	defer func() { humanVncDial = before }()
	humanVncDial = func(ctx context.Context, _ *Server, _ *graphical.Definition) (vnc.HumanConsole, *consoleRefusal) {
		ts.reg.inTenant("w1", new("globex"))
		ts.srv.visits.SessionChanged("w1")
		<-ctx.Done()
		return nil, &consoleRefusal{detail: ctx.Err().Error()}
	}
	base, stop := wsServer(t, ts)
	defer stop()
	header := http.Header{}
	for name, value := range tenantHeaders("admin", "acme") {
		header.Set(name, value)
	}
	socket, _, err := websocket.Dial(t.Context(), base+vncPath("w1", lease, "gt-lv"), &websocket.DialOptions{HTTPHeader: header})
	if err != nil {
		t.Fatal(err)
	}
	_, _, err = socket.Read(t.Context())
	if code := websocket.CloseStatus(err); int(code) != withdrawal.AccessChanged.Code {
		t.Errorf("%v", err)
	}
}
