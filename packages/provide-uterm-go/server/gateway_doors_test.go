//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"errors"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/memory"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaylogin"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// brokenPlane begins nothing once it is broken.
type brokenPlane struct {
	controlplane.Engine
	broken bool
}

func (b *brokenPlane) Begin(ctx context.Context) (controlplane.Tx, error) {
	if b.broken {
		return nil, errors.New("disk")
	}
	return b.Engine.Begin(ctx)
}

// officeOpens is a minute after the server of the office has started.
const officeOpens = 1_800_000_000

// officeServer is a server with one gateway, and the key of that.
type officeServer struct {
	*testServer
	t       *testing.T
	clock   *hub.ManualClock
	log     *bytes.Buffer // the audit log
	logged  bytes.Buffer
	plane   *brokenPlane
	private *ecdsa.PrivateKey
}

type gatewayKey struct {
	Private string `json:"private_pem"`
	Public  string `json:"public_pem"`
}

func officeKey(t *testing.T) gatewayKey {
	t.Helper()
	var keys map[string]gatewayKey
	decodeCorpus(t, "gatewaypass", "keys", &keys)
	return keys["office"]
}

func newOfficeServer(t *testing.T, opt func(*serverconfig.UtermServerConfig, *Deps)) *officeServer {
	t.Helper()
	office := officeKey(t)
	block, _ := pem.Decode([]byte(office.Private))
	key, err := x509.ParsePKCS8PrivateKey(block.Bytes)
	if err != nil {
		t.Fatal(err)
	}
	o := &officeServer{t: t, private: key.(*ecdsa.PrivateKey)}
	o.plane = &brokenPlane{Engine: memory.New(controlplane.Config{Backend: controlplane.BackendMemory})}
	auth := map[string]any{"gateways": []any{map[string]any{"id": "office", "public_key": office.Public, "allow_admin": true}}}
	sessions := []gatewaySession{{ID: "public", DisplayName: "Public", Visibility: "public"}}
	o.testServer, o.clock, o.log = gatewayServer(t, officeOpens-60, auth, sessions, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		deps.ControlPlane, deps.Logger = o.plane, slog.New(slog.NewTextHandler(&o.logged, nil))
		if opt != nil {
			opt(cfg, deps)
		}
	})
	o.clock.SetWall(officeOpens)
	return o
}

func sshKeyLine(name string) (line, fingerprint string) {
	point := sha256.Sum256([]byte(name))
	blob := append([]byte("\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20"), point[:]...)
	digest := sha256.Sum256(blob)
	return "ssh-ed25519 " + base64.StdEncoding.EncodeToString(blob), "SHA256:" + base64.RawStdEncoding.EncodeToString(digest[:])
}

func (o *officeServer) pass(act, key, session string) map[string]string {
	_, fingerprint := sshKeyLine(key)
	return map[string]string{"Authorization": gatewaypass.Make(o.private, gatewaypass.Order{
		Gateway: "office", Audience: "https://uterm.example.com", Act: act, Fingerprint: fingerprint, Address: "192.0.2.7",
		SessionID: session, Now: time.Unix(int64(o.clock.Wall()), 0),
	})}
}

func (o *officeServer) add(headers map[string]string, key string, more map[string]any) *httptest.ResponseRecorder {
	line, _ := sshKeyLine(key)
	body := map[string]any{"public_key": line, "name": key}
	for name, value := range more {
		body[name] = value
	}
	raw, _ := json.Marshal(body)
	return o.do("POST", "/api/ssh-keys", string(raw), headers)
}

// opened is what the person with that key has open.
func (o *officeServer) opened(key string) (*gatewaylogin.Login, *withdrawal.Visit) {
	o.t.Helper()
	login, err := o.srv.logins.Admit(o.t.Context(), gatewaylogin.Knock{
		Authorization: []string{o.pass("open", key, "public")["Authorization"]}, Door: gatewaylogin.Door{Act: "open", SessionID: "public"},
	})
	if err != nil {
		o.t.Fatal(err)
	}
	visit := &withdrawal.Visit{}
	o.srv.logins.Opened(login, visit)
	return login, visit
}

func with(headers map[string]string, name, value string) map[string]string {
	headers[name] = value
	return headers
}

func TestAPassOpensItsDoorAlone(t *testing.T) {
	o := newOfficeServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, Logger: deps.Logger, OnMetric: deps.Metrics.Inc}) // knows its workers
	})
	if rec := o.add(adminHeaders(), "laptop", nil); rec.Code != http.StatusOK {
		t.Fatalf("%d %s", rec.Code, rec.Body)
	}
	refused := func(name string, rec *httptest.ResponseRecorder, reason string) {
		t.Helper()
		events := auditLines(t, o.log.Bytes())
		o.log.Reset()
		if rec.Code != http.StatusUnauthorized || decode(t, rec.Body.Bytes())["detail"] != "authentication required" ||
			len(events) != 1 || events[0]["detail"].(map[string]any)["reason"] != reason {
			t.Errorf("%s: %d %s, wrote %v", name, rec.Code, rec.Body, events)
		}
	}
	o.log.Reset()
	for _, route := range [][2]string{
		{"GET", "/api/sessions"}, {"GET", "/api/ssh-keys"}, {"POST", "/api/ssh-keys"}, {"DELETE", "/api/ssh-keys/x"},
		{"GET", "/worker/public/hijack/x/snapshot"}, {"GET", "/api/graphical-targets"}, {"GET", "/app/"},
	} {
		// What a proxy would say of the caller does not count beside a pass.
		headers := with(with(o.pass("sessions", "laptop", ""), "X-Subject", "root"), "X-Role", "admin")
		refused(strings.Join(route[:], " "), o.do(route[0], route[1], "", headers), "no_door")
	}
	refused("beside a cookie", o.do("GET", "/api/gateway/sessions", "", with(o.pass("sessions", "laptop", ""), "Cookie", "a=b")), "credentials")
	refused("beside an API key", o.do("GET", "/api/gateway/sessions", "", with(o.pass("sessions", "laptop", ""), "X-Api-Key", "x")), "credentials")
	refused("for another door", o.do("GET", "/api/gateway/sessions", "", o.pass("key", "laptop", "")), "door")
	if got := o.metrics.Snapshot()["auth_failures_http_total"]; got != 10 {
		t.Errorf("counted %v refusals", got)
	}

	o.clock.SetWall(officeOpens - 58)
	if rec := o.do("POST", "/api/gateway/key", "", o.pass("key", "laptop", "")); rec.Code != http.StatusServiceUnavailable ||
		decode(t, rec.Body.Bytes())["detail"] != "the server has just started: try again in a moment" {
		t.Errorf("too soon after the start: %d %s", rec.Code, rec.Body)
	}
	o.clock.SetWall(officeOpens)
	o.log.Reset()

	t.Setenv(testModeEnvVar, "1")
	upgrade := func(headers map[string]string) map[string]string {
		return with(with(headers, "Upgrade", "websocket"), "Connection", "Upgrade")
	}
	refused("the shortcut of the browser tests", o.do("GET", "/ws/browser/public/term", "", upgrade(o.pass("open", "other", "public"))), "unknown_key")
	refused("another session", o.do("GET", "/ws/browser/public/term", "", upgrade(o.pass("open", "laptop", "private"))), "session")
	for _, path := range []string{"/ws/worker/public/term", "/tunnel/public"} {
		if rec := o.do("GET", path, "", upgrade(o.pass("open", "laptop", "public"))); rec.Code != http.StatusUnauthorized {
			t.Errorf("%s: %d", path, rec.Code)
		}
	}
	for _, headers := range []map[string]string{adminHeaders(), {}} {
		for _, route := range [][2]string{{"GET", "/api/gateway/sessions"}, {"POST", "/api/gateway/key"}} {
			if rec := o.do(route[0], route[1], "", headers); rec.Code != http.StatusUnauthorized {
				t.Errorf("%v without a pass: %d", route, rec.Code)
			}
		}
	}

	// A hundred at once, and no more.
	status := 0
	for range 101 {
		status = o.do("POST", "/api/gateway/key", "", o.pass("key", "laptop", "")).Code
	}
	if status != http.StatusTooManyRequests {
		t.Errorf("asked too often: %d", status)
	}
	o.clock.SetMonotonic(10)
	o.plane.broken = true
	if rec := o.do("POST", "/api/gateway/key", "", o.pass("key", "laptop", "")); rec.Code != http.StatusInternalServerError {
		t.Errorf("without a store: %d %s", rec.Code, rec.Body)
	}
	if text := o.logged.String(); !strings.Contains(text, "gateway_login_failed failed=true") || strings.Contains(text, "error=disk") || strings.Contains(text, "eyJ") {
		t.Errorf("logged %s", text)
	}
}

func TestWhatAKeyNeeds(t *testing.T) {
	o := newOfficeServer(t, nil)
	given := map[string]any{"subject": "deploy", "role": "operator", "expires_in_s": 3600}
	and := func(name string, value any) map[string]any {
		all := map[string]any{name: value}
		for name, value := range given {
			if _, said := all[name]; !said {
				all[name] = value
			}
		}
		return all
	}
	const (
		noName, noSubject = "name must be 1 to 64 visible characters", "subject must name the person or the program"
		noRole            = "role must be viewer, operator or admin"
		noSeconds         = "expires_in_s must be a whole number from 60 to 31536000"
	)
	for _, row := range []struct {
		more   map[string]any
		detail string
	}{
		{map[string]any{"public_key": nil}, "public_key must be the line of a public key"},
		{map[string]any{"public_key": "ssh-ed25519 AAAA"}, "the public key is damaged: copy the whole line of the file that ends in .pub"},
		{map[string]any{"name": 5}, noName},
		{map[string]any{"name": "\x1b[2J"}, noName},
		{map[string]any{"tenant_id": "globex"}, "only public_key, name, subject, role and expires_in_s are taken"},
		{map[string]any{"subject": "deploy"}, noRole},
		{map[string]any{"role": "admin"}, noSubject},
		{and("subject", ""), noSubject},
		{and("subject", "de\nploy"), noSubject},
		{and("subject", json.RawMessage(`"\ud800"`)), noSubject},
		{and("subject", strings.Repeat("a", 257)), noSubject},
		{and("subject", "share:x"), noSubject},
		{and("subject", 5), noSubject},
		{and("role", "root"), noRole},
		{and("role", nil), noRole},
		{and("expires_in_s", 59), noSeconds},
		{and("expires_in_s", 60.5), noSeconds},
		{and("expires_in_s", 365*86400+1), noSeconds},
		{and("expires_in_s", "3600"), noSeconds},
		{and("expires_in_s", true), noSeconds},
	} {
		if rec := o.add(adminHeaders(), "laptop", row.more); rec.Code != http.StatusUnprocessableEntity || decode(t, rec.Body.Bytes())["detail"] != row.detail {
			t.Errorf("%v: %d %s", row.more, rec.Code, rec.Body)
		}
	}
	if rec := o.do("POST", "/api/ssh-keys", "[]", adminHeaders()); rec.Code != http.StatusUnprocessableEntity {
		t.Errorf("no object: %d", rec.Code)
	}
	if rec := o.do("POST", "/api/ssh-keys", "{}", with(adminHeaders(), "Content-Type", "text/plain")); rec.Code != http.StatusUnprocessableEntity {
		t.Errorf("a form of another page: %d", rec.Code)
	}
	for _, more := range []map[string]any{nil, given} {
		if rec := o.add(with(adminHeaders(), "X-Api-Key", "x"), "laptop", more); rec.Code != http.StatusForbidden {
			t.Errorf("a program adds a key: %d %s", rec.Code, rec.Body)
		}
	}
	if rec := o.add(viewerHeaders(), "laptop", given); rec.Code != http.StatusForbidden || !strings.Contains(rec.Body.String(), "admin role required") {
		t.Errorf("a viewer gives a key away: %d %s", rec.Code, rec.Body)
	}
	for number := range 20 {
		if rec := o.add(viewerHeaders(), strconv.Itoa(number), nil); rec.Code != http.StatusOK {
			t.Fatalf("%d: %d %s", number, rec.Code, rec.Body)
		}
	}
	for _, name := range []string{"0", "one more"} { // which is there, or is one too many
		if rec := o.add(viewerHeaders(), name, nil); rec.Code != http.StatusConflict {
			t.Errorf("%s: %d %s", name, rec.Code, rec.Body)
		}
	}
	for _, seconds := range []any{60, 60.0, 365 * 86400} {
		if rec := o.add(adminHeaders(), "for "+strconv.Itoa(len(o.log.Bytes())), and("expires_in_s", seconds)); rec.Code != http.StatusOK {
			t.Errorf("%v: %d %s", seconds, rec.Code, rec.Body)
		}
	}
	for path, want := range map[string]int{"": 200, "?all=true": 200, "?all=perhaps": 422, "?all=0": 200} {
		if rec := o.do("GET", "/api/ssh-keys"+path, "", adminHeaders()); rec.Code != want {
			t.Errorf("%q: %d %s", path, rec.Code, rec.Body)
		}
	}
}

func TestAStoreOfKeysThatFails(t *testing.T) {
	o := newOfficeServer(t, nil)
	_, fingerprint := sshKeyLine("laptop")
	if rec := o.add(adminHeaders(), "laptop", nil); rec.Code != http.StatusOK {
		t.Fatalf("%d %s", rec.Code, rec.Body)
	}
	if rec := o.do("DELETE", "/api/ssh-keys/"+fingerprint, "", with(viewerHeaders(), "X-Subject", "share:x")); rec.Code != http.StatusForbidden {
		t.Errorf("a link removes a key: %d", rec.Code)
	}
	if rec := o.do("DELETE", "/api/ssh-keys/"+fingerprint, "", viewerHeaders()); rec.Code != http.StatusNotFound {
		t.Errorf("a stranger removes a key: %d", rec.Code)
	}
	o.plane.broken = true
	for _, rec := range []*httptest.ResponseRecorder{
		o.add(adminHeaders(), "other", nil),
		o.do("GET", "/api/ssh-keys", "", adminHeaders()),
		o.do("DELETE", "/api/ssh-keys/"+fingerprint, "", adminHeaders()),
	} {
		if rec.Code != http.StatusInternalServerError || strings.Contains(rec.Body.String(), "disk") {
			t.Errorf("%d %s", rec.Code, rec.Body)
		}
	}
	// Somebody whose keys cannot be told of it is still let in.
	if rec := o.do("GET", "/api/sessions", "", as("eve", "viewer")); rec.Code != http.StatusOK || !strings.Contains(o.logged.String(), "ssh_keys_sign_in_failed") {
		t.Errorf("%d, logged %s", rec.Code, &o.logged)
	}
	o.plane.broken = false
	_, visit := o.opened("laptop")
	o.plane.Engine = &onceThenBroken{Engine: o.plane.Engine}
	if rec := o.do("DELETE", "/api/ssh-keys/"+fingerprint, "", with(adminHeaders(), "X-Api-Key", "x")); rec.Code != http.StatusInternalServerError || visit.End() != nil {
		t.Errorf("a removal that is not followed up: %d", rec.Code)
	}
}

// onceThenBroken begins one thing, and nothing after that.
type onceThenBroken struct {
	controlplane.Engine
	begun bool
}

func (o *onceThenBroken) Begin(ctx context.Context) (controlplane.Tx, error) {
	if o.begun {
		return nil, errors.New("disk")
	}
	o.begun = true
	return o.Engine.Begin(ctx)
}

func TestWhereKeysAreRegistered(t *testing.T) {
	for appPath, page := range map[string]string{"/app": "/app/ssh-keys", "/ui": "/ui/ssh-keys", "/": "/ssh-keys"} {
		o := newOfficeServer(t, func(cfg *serverconfig.UtermServerConfig, _ *Deps) { cfg.UI.AppPath = appPath })
		rec := o.do("GET", page, "", viewerHeaders())
		if rec.Code != http.StatusOK || extractBootstrap(t, rec.Body.String())["page_kind"] != "ssh-keys" || len(rec.Header()["Set-Cookie"]) != 2 {
			t.Errorf("%s: %d %v", page, rec.Code, rec.Header())
		}
		if page == gatewaypass.KeysPage {
			continue
		}
		rec = o.do("GET", gatewaypass.KeysPage, "", viewerHeaders())
		if rec.Code != http.StatusTemporaryRedirect || rec.Header().Get("Location") != ".."+page {
			t.Errorf("%s: %d %v", appPath, rec.Code, rec.Header())
		}
	}
	ts := newTestServer(t, nil)
	for _, path := range []string{"/app/ssh-keys", "/api/ssh-keys", "/api/gateway/sessions"} {
		if rec := ts.do("GET", path, "", adminHeaders()); rec.Code != http.StatusNotFound {
			t.Errorf("%s without a gateway: %d", path, rec.Code)
		}
	}
}

// A server that runs looks at the keys by itself.
func TestAServerLooksAtItsKeys(t *testing.T) {
	o := newOfficeServer(t, nil)
	o.add(adminHeaders(), "laptop", nil)
	_, visit := o.opened("laptop")
	ctx, cancel := context.WithCancel(t.Context())
	defer func() { cancel(); o.srv.sweepWG.Wait() }()
	o.srv.StartSweeps(ctx)
	o.clock.SetWall(officeOpens + 31*86400)
	select {
	case <-visit.Ended():
	case <-time.After(10 * time.Second):
		t.Error("nothing ended")
	}
}

func TestAServerWhoseGatewayCannotBeUsed(t *testing.T) {
	deps, cfg := newTestServer(t, nil).srv.deps, serverconfig.DefaultServerConfig()
	deps.Config = cfg
	cfg.Auth.Gateways = []serverconfig.GatewayConfig{{ID: "office", PublicKey: "none"}}
	if _, err := New(deps); err == nil || !strings.Contains(err.Error(), "public_key of 'office'") {
		t.Errorf("%v", err)
	}
}
