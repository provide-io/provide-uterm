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
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// ── test doubles ────────────────────────────────────────────────────────────

// fakeTunnel is an in-memory tunnelConn: Recv drains recvCh (or unblocks on
// Close), SendData records payloads.
type fakeTunnel struct {
	connectErr error
	openErr    error
	sendErr    error
	mu         sync.Mutex
	blocked    chan struct{} // while it is there, SendData waits
	sent       [][]byte
	opened     bool
	closed     bool
	recvCh     chan tunnelclient.Frame
	closeCh    chan struct{}
}

func newFakeTunnel() *fakeTunnel {
	return &fakeTunnel{recvCh: make(chan tunnelclient.Frame, 8), closeCh: make(chan struct{})}
}

func (f *fakeTunnel) Connect(context.Context) error { return f.connectErr }

func (f *fakeTunnel) OpenTerminal(_ context.Context, _, _ int) error {
	f.mu.Lock()
	f.opened = true
	f.mu.Unlock()
	return f.openErr
}

func (f *fakeTunnel) SendData(ctx context.Context, data []byte, _ byte) error {
	f.mu.Lock()
	blocked := f.blocked
	f.mu.Unlock()
	if blocked != nil {
		select {
		case <-blocked:
		case <-f.closeCh:
		case <-ctx.Done():
			return ctx.Err()
		}
	}
	if f.sendErr != nil {
		return f.sendErr
	}
	f.mu.Lock()
	f.sent = append(f.sent, append([]byte(nil), data...))
	f.mu.Unlock()
	return nil
}

func (f *fakeTunnel) Recv(ctx context.Context) (tunnelclient.Frame, error) {
	select {
	case fr := <-f.recvCh:
		return fr, nil
	case <-f.closeCh:
		return tunnelclient.Frame{}, io.EOF
	case <-ctx.Done():
		return tunnelclient.Frame{}, ctx.Err()
	}
}

func (f *fakeTunnel) Close() error {
	f.mu.Lock()
	already := f.closed
	f.closed = true
	f.mu.Unlock()
	if !already {
		close(f.closeCh)
	}
	return nil
}

func (f *fakeTunnel) block() {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.blocked = make(chan struct{})
}

func (f *fakeTunnel) unblock() {
	f.mu.Lock()
	defer f.mu.Unlock()
	close(f.blocked)
	f.blocked = nil
}

func (f *fakeTunnel) isClosed() bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.closed
}

func (f *fakeTunnel) shown() string {
	f.mu.Lock()
	defer f.mu.Unlock()
	return string(bytes.Join(f.sent, nil))
}

// waitFor polls cond until true or the deadline, failing the test on timeout.
func waitFor(t *testing.T, cond func() bool, msg string) {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		if cond() {
			return
		}
		time.Sleep(2 * time.Millisecond)
	}
	t.Fatalf("timed out waiting for %s", msg)
}

// ── createRelayTunnel ───────────────────────────────────────────────────────

func TestPamCreateRelayTunnelSuccess(t *testing.T) {
	type req struct {
		path, auth, ctype string
		body              map[string]any
	}
	got := make(chan req, 1)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var b map[string]any
		_ = json.NewDecoder(r.Body).Decode(&b)
		got <- req{path: r.URL.Path, auth: r.Header.Get("Authorization"), ctype: r.Header.Get("Content-Type"), body: b}
		_ = json.NewEncoder(w).Encode(map[string]string{
			"worker_token": "wtok", "ws_endpoint": "wss://tunnel.example/ws",
		})
	}))
	defer srv.Close()

	pi := newPamIntegration(serverconfig.PamConfig{RelayURL: strptr(srv.URL), RelayToken: strptr("rtok")}, newFakeRegistry())
	token, endpoint, err := pi.createRelayTunnel(context.Background(), "pam-a-1", "a (pts/1)")
	if err != nil {
		t.Fatalf("createRelayTunnel: %v", err)
	}
	if token != "wtok" || endpoint != "wss://tunnel.example/ws" {
		t.Fatalf("parsed wrong: token=%q endpoint=%q", token, endpoint)
	}
	select {
	case c := <-got:
		if c.path != "/api/tunnels" || c.auth != "Bearer rtok" || c.ctype != "application/json" {
			t.Fatalf("unexpected request: %+v", c)
		}
		if c.body["session_id"] != "pam-a-1" || c.body["display_name"] != "a (pts/1)" || c.body["tunnel_type"] != "terminal" {
			t.Fatalf("unexpected body: %+v", c.body)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("relay never received the tunnels POST")
	}
}

func TestPamCreateRelayTunnelStatusError(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusInternalServerError)
	}))
	defer srv.Close()
	pi := newPamIntegration(serverconfig.PamConfig{RelayURL: strptr(srv.URL), RelayToken: strptr("t")}, newFakeRegistry())
	if _, _, err := pi.createRelayTunnel(context.Background(), "s", "d"); err == nil {
		t.Fatal("want error on 500 response")
	}
}

func TestPamCreateRelayTunnelBadJSON(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("not json"))
	}))
	defer srv.Close()
	pi := newPamIntegration(serverconfig.PamConfig{RelayURL: strptr(srv.URL), RelayToken: strptr("t")}, newFakeRegistry())
	if _, _, err := pi.createRelayTunnel(context.Background(), "s", "d"); err == nil {
		t.Fatal("want error on unparseable body")
	}
}

func TestPamCreateRelayTunnelEgressBlocked(t *testing.T) {
	pi := newPamIntegration(serverconfig.PamConfig{
		RelayURL: strptr("http://169.254.169.254"), RelayToken: strptr("t"),
	}, newFakeRegistry())
	if _, _, err := pi.createRelayTunnel(context.Background(), "s", "d"); err == nil {
		t.Fatal("want error when the target is egress-blocked")
	}
}

func TestPamCreateRelayTunnelPostError(t *testing.T) {
	pi := newPamIntegration(serverconfig.PamConfig{
		RelayURL: strptr("http://127.0.0.1:1"), RelayToken: strptr("t"),
	}, newFakeRegistry())
	if _, _, err := pi.createRelayTunnel(context.Background(), "s", "d"); err == nil {
		t.Fatal("want error when the POST is refused")
	}
}

// ── the bridge ──────────────────────────────────────────────────────────────

const relayClear = "\x1b[H\x1b[2J"

// pamHub is a hub with a resume store, and the worker of its session s1.
func pamHub(t *testing.T) (*hub.TermHub, *fakeWorkerWS) {
	t.Helper()
	h := hub.NewTermHub(hub.TermHubConfig{
		Clock: hub.NewRealClock(), Logger: slog.New(slog.DiscardHandler),
		ResumeStore: hub.NewInMemoryResumeStore(hub.NewRealClock(), nil), AllowWorkersWithoutToken: true,
	})
	worker := &fakeWorkerWS{}
	if _, err := h.RegisterWorker(context.Background(), "s1", worker); err != nil {
		t.Fatal(err)
	}
	return h, worker
}

func startBridge(t *testing.T, h *hub.TermHub, writable bool, tunnel *fakeTunnel) *PamTunnelBridge {
	t.Helper()
	bridge := NewPamTunnelBridge(h, "s1", writable, tunnel, quietLogger())
	if err := bridge.Start(context.Background()); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(bridge.Stop)
	return bridge
}

func (f *fakeWorkerWS) got(kind string) []map[string]any {
	f.mu.Lock()
	defer f.mu.Unlock()
	var got []map[string]any
	for _, sent := range f.sent {
		chunks, _ := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(sent)
		for _, chunk := range chunks {
			if control, ok := chunk.(controlchannel.ControlChunk); ok && control.Control["type"] == kind {
				got = append(got, control.Control)
			}
		}
	}
	return got
}

func tellScreen(t *testing.T, h *hub.TermHub, screen string) {
	t.Helper()
	if err := h.Broadcast(context.Background(), "s1", map[string]any{"type": "snapshot", "screen": screen}); err != nil {
		t.Fatal(err)
	}
}

func tellOutput(t *testing.T, h *hub.TermHub, data string) {
	t.Helper()
	if err := h.Broadcast(context.Background(), "s1", map[string]any{"type": "term", "data": data}); err != nil {
		t.Fatal(err)
	}
}

func browserCount(h *hub.TermHub) int {
	st := h.Registry.Get("s1")
	if st == nil {
		return 0
	}
	return len(st.Browsers)
}

func TestABridgeOpensATerminalAndAsksForWhatIsOnTheScreen(t *testing.T) {
	h, worker := pamHub(t)
	tunnel := newFakeTunnel()
	before := len(worker.got("snapshot_req"))
	bridge := startBridge(t, h, true, tunnel)
	if !tunnel.opened || browserCount(h) != 1 || len(worker.got("snapshot_req")) != before+1 {
		t.Fatalf("opened %t, %d browsers, asked %d times", tunnel.opened, browserCount(h), len(worker.got("snapshot_req"))-before)
	}
	if who, _ := bridge.UtermPrincipal().(*hub.Principal); who.SubjectID != "pam-relay:s1" || !who.Roles["admin"] {
		t.Errorf("the hub takes the relay for %+v", who)
	}
}

func TestASessionThatTellsOnlyItsScreenIsDrawnEveryTime(t *testing.T) {
	h, _ := pamHub(t)
	tunnel := newFakeTunnel()
	startBridge(t, h, true, tunnel)
	tellScreen(t, h, "a\nb")
	_ = h.Broadcast(context.Background(), "s1", map[string]any{"type": "analysis", "formatted": "nothing for a terminal"})
	tellScreen(t, h, "a\nb\nc")
	want := relayClear + "a\r\nb" + relayClear + "a\r\nb\r\nc"
	waitFor(t, func() bool { return tunnel.shown() == want }, "both screens")
}

func TestASessionThatTellsItsOutputIsDrawnOnce(t *testing.T) {
	h, _ := pamHub(t)
	tunnel := newFakeTunnel()
	startBridge(t, h, true, tunnel)
	tellScreen(t, h, "a")
	tellOutput(t, h, "b\r\n")
	tellScreen(t, h, "ab")
	tellOutput(t, h, "c")
	waitFor(t, func() bool { return tunnel.shown() == relayClear+"ab\r\nc" }, "the output")
}

func TestAfterOutputWasDroppedTheScreenIsDrawnAnew(t *testing.T) {
	h, worker := pamHub(t)
	tunnel := newFakeTunnel()
	startBridge(t, h, true, tunnel)
	answer := map[string]any{"type": "snapshot", "screen": ""}
	if err := h.ShowThoseWhoWait(t.Context(), "s1", worker, answer); err != nil {
		t.Fatal(err)
	}
	tunnel.block()
	tellOutput(t, h, "first ")
	tellOutput(t, h, strings.Repeat("x", hub.MaxWaitingChars))
	tellOutput(t, h, "third")
	asked := len(worker.got("snapshot_req"))
	tunnel.unblock()
	waitFor(t, func() bool { return len(worker.got("snapshot_req")) == asked+1 }, "a question for the screen")
	tellScreen(t, h, "all of it")
	waitFor(t, func() bool { return tunnel.shown() == relayClear+"first "+relayClear+"all of it" }, "the screen")
}

func TestWhatIsTypedOverThere(t *testing.T) {
	for writable, want := range map[bool]string{true: "aé", false: ""} {
		h, worker := pamHub(t)
		tunnel := newFakeTunnel()
		startBridge(t, h, writable, tunnel)
		for _, frame := range []tunnelclient.Frame{
			{Channel: tunnelclient.ChannelHTTP, Payload: []byte("no")},
			{Channel: tunnelclient.ChannelData, Payload: []byte("a\xc3")},
			{Channel: tunnelclient.ChannelData, Payload: []byte("\xa9")},
			{Channel: tunnelclient.ChannelData, Flags: tunnelclient.FlagEOF},
		} {
			tunnel.recvCh <- frame
		}
		waitFor(t, tunnel.isClosed, "the end")
		if typed := worker.typed(t); typed != want {
			t.Errorf("writable %t: typed %q, want %q", writable, typed, want)
		}
	}
}

func TestABridgeThatEndsLeavesNothingBehind(t *testing.T) {
	for how, end := range map[string]func(*PamTunnelBridge, *fakeTunnel){
		"the tunnel is lost": func(_ *PamTunnelBridge, tunnel *fakeTunnel) { _ = tunnel.Close() },
		"the tunnel ends": func(_ *PamTunnelBridge, tunnel *fakeTunnel) {
			tunnel.recvCh <- tunnelclient.Frame{Flags: tunnelclient.FlagEOF}
		},
		"the hub closes it":       func(bridge *PamTunnelBridge, _ *fakeTunnel) { _ = bridge.Close(context.Background(), 1000, "") },
		"the relay takes nothing": func(bridge *PamTunnelBridge, _ *fakeTunnel) { bridge.outbox.peer.close(hub.CloseTooSlow, "") },
		"stopped twice":           func(bridge *PamTunnelBridge, _ *fakeTunnel) { bridge.Stop(); bridge.Stop() },
	} {
		h, _ := pamHub(t)
		tunnel := newFakeTunnel()
		bridge := startBridge(t, h, true, tunnel)
		if n := h.ResumeStore().(*hub.InMemoryResumeStore).Len(); n != 0 {
			t.Errorf("%s: %d resume tokens", how, n)
		}
		end(bridge, tunnel)
		<-bridge.typing
		if !tunnel.isClosed() || browserCount(h) != 0 {
			t.Errorf("%s: closed %t, %d browsers", how, tunnel.isClosed(), browserCount(h))
		}
	}
}

func TestAHubThatKeepsNoResumeTokensDoesAsWell(t *testing.T) {
	ts := newTestServer(t, nil)
	startBridge(t, ts.hub, true, newFakeTunnel())
	if browserCount(ts.hub) != 1 {
		t.Error("the session has no browser more")
	}
}

// brokenResumeStore gives tokens and takes none back.
type brokenResumeStore struct{ *hub.InMemoryResumeStore }

func (brokenResumeStore) Revoke(context.Context, string) error { return errBoom }

func TestABridgeThatCannotStartLeavesNoBrowser(t *testing.T) {
	h, _ := pamHub(t)
	unrevoked := hub.NewTermHub(hub.TermHubConfig{
		Clock: hub.NewRealClock(), Logger: slog.New(slog.DiscardHandler),
		ResumeStore: brokenResumeStore{hub.NewInMemoryResumeStore(hub.NewRealClock(), nil)},
	})
	full := hub.NewTermHub(hub.TermHubConfig{
		Clock: hub.NewRealClock(), Logger: slog.New(slog.DiscardHandler), MaxConnectionsPerPrincipal: 1,
	})
	startBridge(t, full, true, newFakeTunnel())
	for how, one := range map[string]struct {
		hub    *hub.TermHub
		tunnel *fakeTunnel
		left   int
	}{
		"no connection":           {h, &fakeTunnel{connectErr: errBoom, closeCh: make(chan struct{})}, 0},
		"no terminal":             {h, &fakeTunnel{openErr: errBoom, closeCh: make(chan struct{})}, 0},
		"a token that stays":      {unrevoked, newFakeTunnel(), 0},
		"as many as may be there": {full, newFakeTunnel(), 1},
	} {
		err := NewPamTunnelBridge(one.hub, "s1", true, one.tunnel, quietLogger()).Start(context.Background())
		if err == nil || !one.tunnel.isClosed() || browserCount(one.hub) != one.left {
			t.Errorf("%s: %v, closed %t, %d browsers", how, err, one.tunnel.isClosed(), browserCount(one.hub))
		}
	}
}

func TestTheRelayIsShownNoFrameThatIsNone(t *testing.T) {
	h, _ := pamHub(t)
	bridge := startBridge(t, h, true, newFakeTunnel())
	if err := bridge.show(context.Background(), "\x10\x02not a length"); err == nil {
		t.Error("a frame that is none was taken")
	}
	failing := newFakeTunnel()
	failing.sendErr = errBoom
	bridge = startBridge(t, h, true, failing)
	if err := bridge.show(context.Background(), "text"); !errors.Is(err, errBoom) {
		t.Errorf("a tunnel that takes nothing: %v", err)
	}
}

// ── logins and their bridges ────────────────────────────────────────────────

// relayTunnelServer returns an httptest server that answers pam-events with 200
// and tunnels with a valid provisioning body.
func relayTunnelServer(t *testing.T) *httptest.Server {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/tunnels" {
			_ = json.NewEncoder(w).Encode(map[string]string{"worker_token": "wtok", "ws_endpoint": "wss://t/ws"})
			return
		}
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(srv.Close)
	return srv
}

// relayedLogins is an integration that shows its logins at relay, through tunnel.
func relayedLogins(t *testing.T, relay string, tunnel tunnelConn) (*PamIntegration, *hub.TermHub) {
	t.Helper()
	h, _ := pamHub(t)
	pi := NewPamIntegration(serverconfig.PamConfig{
		Mode: "notify", AutoSession: true, RelayURL: &relay, RelayToken: strptr("t"),
	}, newFakeRegistry(), h, nil, quietLogger())
	pi.newTunnel = func(string, string) tunnelConn { return tunnel }
	return pi, h
}

func (p *PamIntegration) bridgeCount() int {
	p.bridgesMu.Lock()
	defer p.bridgesMu.Unlock()
	return len(p.bridges)
}

func TestALoginHasABridgeForAsLongAsItLasts(t *testing.T) {
	tunnel := newFakeTunnel()
	pi, _ := relayedLogins(t, relayTunnelServer(t).URL, tunnel)
	login := pty.PamEvent{Event: "open", Username: "a", TTY: "/dev/pts/1"}
	pi.onOpen(context.Background(), login, false)
	if pi.bridgeCount() != 1 || !tunnel.opened {
		t.Fatalf("%d bridges, tunnel opened %t", pi.bridgeCount(), tunnel.opened)
	}
	pi.onClose(context.Background(), login)
	if pi.bridgeCount() != 0 || !tunnel.isClosed() {
		t.Fatalf("after the login: %d bridges, tunnel closed %t", pi.bridgeCount(), tunnel.isClosed())
	}
}

func TestTheBridgesEndWithTheServer(t *testing.T) {
	tunnel := newFakeTunnel()
	pi, _ := relayedLogins(t, relayTunnelServer(t).URL, tunnel)
	login := pty.PamEvent{Event: "open", Username: "a"}
	pi.onOpen(context.Background(), login, false)
	pi.stopBridges()
	if !tunnel.isClosed() {
		t.Error("a bridge outlived the server")
	}
	late := newFakeTunnel()
	pi.newTunnel = func(string, string) tunnelConn { return late }
	pi.onOpen(context.Background(), login, false)
	if !late.isClosed() {
		t.Error("a bridge began after the end")
	}
}

func TestALoginThatEndsWhileItsTunnelIsMadeHasNone(t *testing.T) {
	tunnel := newFakeTunnel()
	pi, _ := relayedLogins(t, relayTunnelServer(t).URL, tunnel)
	pi.provisionTunnel(context.Background(), pty.PamEvent{Username: "a"}, "s1") // no login is open
	if pi.bridgeCount() != 0 || !tunnel.isClosed() {
		t.Errorf("%d bridges, tunnel closed %t", pi.bridgeCount(), tunnel.isClosed())
	}
}

func TestALoginWithoutASessionHasNoTunnel(t *testing.T) {
	asked := false
	relay := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		asked = asked || r.URL.Path == "/api/tunnels"
	}))
	defer relay.Close()
	pi, _ := relayedLogins(t, relay.URL, newFakeTunnel())
	pi.cfg.AutoSession = false
	pi.onOpen(context.Background(), pty.PamEvent{Event: "open", Username: "a"}, false)
	if asked {
		t.Error("the relay was asked for a tunnel that shows nothing")
	}
}

func TestARelayWithoutATunnel(t *testing.T) {
	refusing := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusInternalServerError)
	}))
	defer refusing.Close()
	lost := newFakeTunnel()
	lost.connectErr = errBoom
	for relay, tunnel := range map[string]*fakeTunnel{refusing.URL: newFakeTunnel(), relayTunnelServer(t).URL: lost} {
		pi, h := relayedLogins(t, relay, tunnel)
		pi.onOpen(context.Background(), pty.PamEvent{Event: "open", Username: "a"}, false)
		if pi.bridgeCount() != 0 || browserCount(h) != 0 {
			t.Errorf("%d bridges, %d browsers", pi.bridgeCount(), browserCount(h))
		}
	}
}

// What the relay answers is no more trusted than the relay is: its endpoint has
// to pass the integration's own guard.
func TestTheRelaysTunnelEndpointIsGuarded(t *testing.T) {
	relay := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = io.WriteString(w, `{"worker_token":"t","ws_endpoint":"ws://tunnel.example/t"}`)
	}))
	defer relay.Close()
	var log bytes.Buffer
	h, _ := pamHub(t)
	pi := NewPamIntegration(serverconfig.PamConfig{
		Mode: "notify", RelayURL: strptr(relay.URL), RelayToken: strptr("t"),
	}, newFakeRegistry(), h, NewEgressGuard(fixedResolver("169.254.169.254"), nil), slog.New(slog.NewTextHandler(&log, nil)))
	pi.provisionTunnel(context.Background(), pty.PamEvent{Username: "a"}, "s1")
	if pi.bridgeCount() != 0 || !strings.Contains(log.String(), "pam_tunnel_start_failed") ||
		strings.Contains(log.String(), "blocked metadata address") || !strings.Contains(log.String(), "failed=true") {
		t.Errorf("%d bridges, %s", pi.bridgeCount(), log.String())
	}
}
