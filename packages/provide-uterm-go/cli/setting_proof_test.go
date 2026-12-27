//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"io"
	"maps"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"
	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// A setting that the table calls applied changes what a server does. For each
// there is a question that one server without it and one with it answer
// differently: a setting that nothing reads is answered alike, whatever the table
// claims.

type document = map[string]any

// proof is one setting, and what a server answers without it and with it.
type proof struct {
	// given is what both servers are given, and set what only the second one is.
	given, set document
	ask        func(*provenServer) any
	answers    [2]any
	// seam, when set, changes what the servers are built from.
	seam func(*server.Deps)
	// awaited says that the answer is to be that something comes to be.
	awaited bool
	// refusable says that a server that does not start is an answer too.
	refusable bool
}

// notStarted is the answer of a server that does not start, to any question.
const notStarted = "notStarted"

const (
	proofKey = "proof-test-secret-32-byte-minimum-key" // pragma: allowlist secret
	otherKey = "other-test-secret-32-byte-minimum-key" // pragma: allowlist secret
	patience = 5 * time.Second
	// aWhile is how long nothing has to happen for it to count as never.
	aWhile = 300 * time.Millisecond
)

// provenServer is a running server that is asked something.
type provenServer struct {
	*serverBundle
	*testing.T
	url        string
	recordings recording.Store
	// window is how long what is asked for has to come to be: only a while, where
	// the answer is to be that it does not.
	window time.Duration
}

// over is what the later documents say, on top of what the earlier ones do.
func over(documents ...document) document {
	whole := document{}
	for _, one := range documents {
		for name, value := range one {
			below, isTable := whole[name].(document)
			above, stays := value.(document)
			if isTable && stays {
				value = over(below, above)
			}
			whole[name] = value
		}
	}
	return whole
}

// Some corpora start hundreds of independent loopback servers. A shared
// test host can spread those connections out while earlier sockets expire.
func proofServerDelay(value string, set bool) (time.Duration, error) {
	if !set {
		return 0, nil
	}
	ms, err := strconv.ParseUint(value, 10, 16)
	if err != nil || ms < 1 || ms > 1000 {
		return 0, errors.New("UTERM_TEST_SERVER_DELAY_MS must be an integer from 1 to 1000")
	}
	return time.Duration(ms) * time.Millisecond, nil
}

// The settings table runs its proofs in parallel. Space out starts across
// the suite without holding the lock while any server handles a request.
var proofStarts sync.Mutex

// answer builds a server from doc and has it asked. It has to start, unless p.refusable.
func (p proof) answer(t *testing.T, doc document) any {
	t.Helper()
	delay, err := proofServerDelay(os.LookupEnv("UTERM_TEST_SERVER_DELAY_MS"))
	if err != nil {
		t.Fatal(err)
	}
	if delay != 0 {
		proofStarts.Lock()
		time.Sleep(delay)
		proofStarts.Unlock()
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = ln.Close() }()
	url := "http://" + ln.Addr().String()
	dir := t.TempDir()
	cfg, err := serverconfig.ConfigFromMapping(over(document{
		"server": document{"port": ln.Addr().(*net.TCPAddr).Port, "public_base_url": url},
		"auth": document{"mode": "jwt", "jwt_public_key_pem": proofKey, "jwt_algorithms": []any{"HS256"},
			"worker_bearer_token": proofKey},
		"recording": document{"directory": filepath.Join(dir, "recordings")},
		"profiles":  document{"directory": filepath.Join(dir, "profiles")},
		"sessions":  []any{},
	}, doc))
	if err != nil {
		return p.refused(t, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	var recordings recording.Store
	bundle, err := buildServerFromConfig(ctx, cfg, "", func(s *buildSeams) {
		s.newServer = func(deps server.Deps) (*server.Server, error) {
			if p.seam != nil {
				p.seam(&deps)
			}
			recordings = deps.Recording
			return server.New(deps)
		}
	})
	if err != nil {
		return p.refused(t, err)
	}
	ended := make(chan struct{})
	go func() {
		defer close(ended)
		_ = bundle.srv.Serve(ctx, ln)
	}()
	defer func() {
		cancel()
		<-ended
		_ = bundle.shutdown()
	}()
	s := &provenServer{serverBundle: bundle, T: t, url: url, recordings: recordings, window: aWhile}
	if p.awaited {
		s.window = patience
	}
	s.eventually(func() bool { return s.do(ask{path: "/readyz"}).status == http.StatusOK })
	return p.ask(s)
}

func (p proof) refused(t *testing.T, why error) any {
	t.Helper()
	if !p.refusable {
		t.Fatalf("the server does not start: %v", why)
	}
	return notStarted
}

// eventually waits until something is so, and says whether it came to be.
func (s *provenServer) eventually(so func() bool) bool { return holds(patience, so) }

// soon is eventually, for what may never be so.
func (s *provenServer) soon(so func() bool) bool { return holds(s.window, so) }

func holds(limit time.Duration, so func() bool) bool {
	for deadline := time.Now().Add(limit); !so(); time.Sleep(5 * time.Millisecond) {
		if time.Now().After(deadline) {
			return false
		}
	}
	return true
}

// ask is a request. It is an admin's unless it says whose it is.
type ask struct {
	method, path string
	// claims are the caller's, over the usual ones; anonymous has no token at all.
	claims    document
	anonymous bool
	header    map[string]string
	// body is sent as JSON, or as it is when it is bytes.
	body any
}

type reply struct {
	status int
	header http.Header
	body   string
	object document
}

// token is a caller's, signed as the servers here expect it.
func token(claims document) string {
	now := time.Now().Unix()
	usual := document{"sub": "alice", "iss": "provide-uterm", "aud": "provide-uterm-server", "iat": now - 60, "exp": now + 600}
	signed, err := jwt.NewWithClaims(jwt.SigningMethodHS256, jwt.MapClaims(over(usual, claims))).SignedString([]byte(proofKey))
	if err != nil {
		panic(err) // a key of bytes always signs
	}
	return signed
}

func (a ask) headers() http.Header {
	headers := http.Header{}
	if !a.anonymous {
		claims := a.claims
		if claims == nil {
			claims = document{"roles": "admin"}
		}
		headers.Set("Authorization", "Bearer "+token(claims))
	}
	for name, value := range a.header {
		headers.Set(name, value)
	}
	return headers
}

func (s *provenServer) do(a ask) reply {
	s.Helper()
	method := a.method
	var body []byte
	headers := a.headers()
	if raw, asItIs := a.body.([]byte); asItIs {
		body = raw
	} else if a.body != nil {
		body, _ = json.Marshal(a.body)
		method = cmp.Or(method, http.MethodPost)
		headers.Set("Content-Type", "application/json")
	}
	req, err := http.NewRequest(method, s.url+a.path, bytes.NewReader(body))
	if err != nil {
		s.Fatal(err)
	}
	req.Header = headers
	resp, err := (&http.Transport{DisableKeepAlives: true}).RoundTrip(req) // follows no redirect
	if err != nil {
		return reply{} // not up yet
	}
	defer func() { _ = resp.Body.Close() }()
	text, _ := io.ReadAll(resp.Body)
	out := reply{status: resp.StatusCode, header: resp.Header, body: string(text)}
	_ = json.Unmarshal(text, &out.object)
	return out
}

// at makes a request as a says, without a connection: for a test that makes thousands.
func (s *provenServer) at(method, path string, a ask, body any) reply {
	var sent []byte
	if body != nil {
		sent, _ = json.Marshal(body)
	}
	req := httptest.NewRequest(method, path, bytes.NewReader(sent))
	req.RemoteAddr, req.Host = "127.0.0.1:1", strings.TrimPrefix(s.url, "http://")
	req.Header = a.headers()
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	s.srv.Handler().ServeHTTP(rec, req)
	out := reply{status: rec.Code, header: rec.Header(), body: rec.Body.String()}
	_ = json.Unmarshal(rec.Body.Bytes(), &out.object)
	return out
}

// from asks for path with cookie as somebody at another address.
func (s *provenServer) from(address, path string, cookie *http.Cookie) int {
	req := httptest.NewRequest(http.MethodGet, path, nil)
	req.RemoteAddr = address + ":1"
	req.AddCookie(cookie)
	rec := httptest.NewRecorder()
	s.srv.Handler().ServeHTTP(rec, req)
	return rec.Code
}

// dial opens a WebSocket, and returns it with the status of the handshake.
func (s *provenServer) dial(path string, headers http.Header) (*websocket.Conn, int) {
	s.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	defer cancel()
	conn, resp, err := websocket.Dial(ctx, s.url+path, &websocket.DialOptions{HTTPHeader: headers})
	if resp == nil {
		s.Fatal(err)
	}
	if err == nil {
		s.Cleanup(func() { _ = conn.CloseNow() })
	}
	return conn, resp.StatusCode
}

// worker connects one as id, and returns it once the server knows it.
func (s *provenServer) worker(id string) *websocket.Conn {
	s.Helper()
	conn, status := s.dial("/ws/worker/"+id+"/term", http.Header{"Authorization": {"Bearer " + *s.cfg.Auth.WorkerBearerToken}})
	if conn == nil || !s.eventually(func() bool { return s.hub.Registry.Get(id) != nil }) {
		s.Fatalf("the worker was not admitted: %d", status)
	}
	return conn
}

// The usual questions.

func status(a ask) func(*provenServer) any {
	return func(s *provenServer) any { return s.do(a).status }
}

func running(*provenServer) any { return "running" }

func header(name string) func(*provenServer) any {
	return func(s *provenServer) any { return s.do(ask{path: "/healthz"}).header.Get(name) }
}

// pageSays asks whether the first page has text.
func pageSays(text string) func(*provenServer) any {
	return func(s *provenServer) any { return strings.Contains(s.do(ask{path: "/app/"}).body, text) }
}

// endpoint is what the servers call: an identity provider, a policy engine and
// whatever else is somebody's webhook.
type endpoint struct {
	*httptest.Server
	mu   sync.Mutex
	seen []received
}

type received struct {
	path   string
	header http.Header
	body   string
	object document
}

// says is how an endpoint answers. It repeats the nonce of the question and signs
// with proofKey, unless told otherwise.
type says struct {
	reply     document
	status    int
	unsigned  bool
	withNonce bool
	slow      time.Duration
}

func newEndpoint(t *testing.T, how says) *endpoint {
	t.Helper()
	e := &endpoint{}
	e.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		seen := received{path: r.URL.Path, header: r.Header, body: string(body)}
		if r.Method == http.MethodConnect {
			seen.path = r.Host
		}
		_ = json.Unmarshal(body, &seen.object)
		e.mu.Lock()
		e.seen = append(e.seen, seen)
		e.mu.Unlock()
		time.Sleep(how.slow)
		answer := maps.Clone(how.reply)
		if answer != nil && how.withNonce {
			answer["nonce"] = seen.object["nonce"]
		}
		said, _ := json.Marshal(answer)
		if !how.unsigned {
			now := strconv.FormatInt(time.Now().Unix(), 10)
			w.Header().Set("X-Uterm-Timestamp", now)
			w.Header().Set("X-Uterm-Signature", sign(proofKey, string(said), now))
		}
		if how.status != 0 {
			w.WriteHeader(how.status)
		}
		_, _ = w.Write(said)
	}))
	t.Cleanup(e.Close)
	return e
}

func sign(key, body, timestamp string) string {
	return serverauth.BuildWebhookSignature(key, []byte(body), timestamp)
}

// called waits for a call that is as wanted, among those since the last time.
func (e *endpoint) called(limit time.Duration, wanted func(received) bool) bool {
	found := holds(limit, func() bool {
		e.mu.Lock()
		defer e.mu.Unlock()
		return slices.ContainsFunc(e.seen, wanted)
	})
	e.mu.Lock()
	defer e.mu.Unlock()
	e.seen = nil
	return found
}

func anyCall(received) bool { return true }

// provenByOthers are the settings that are no matter of security and take a clock
// or a restart to be seen, with the test that shows what each does.
var provenByOthers = map[string]string{
	"sessions.presence":                 "server/deck_test.go:TestDeckSessionSettings",
	"sessions.auto_transfer_idle_s":     "server/deck_test.go:TestDeckSessionSettings",
	"sessions.keystroke_queue":          "server/deck_test.go:TestDeckSessionSettings",
	"sessions.keystroke_replay_confirm": "server/deck_test.go:TestDeckSessionSettings",

	"join_screen_timeout":                           "hub/join_screen_timeout_test.go:TestJoinScreenTimeout",
	"allow_stale_owner_role_resume":                 "server/ws_browser_resume_rights_test.go:TestAnOwnerWhoComesBackTooLate",
	"auth.ssh_key_max_idle_days":                    "server/gateway_login_corpus_test.go:TestGatewayLoginCorpus",
	"graphical_targets.config":                      "server/bridge_rest_gui_attach_test.go:TestSeedGraphicalTargetsLitevirt",
	"graphical_targets.vm_name":                     "server/bridge_rest_gui_attach_test.go:TestSeedGraphicalTargetsLitevirt",
	"recording.retention_s":                         "server/sweeps_retention_test.go:TestRecordingsAreDeletedPastTheirRetention",
	"recording.screen_interval_s":                   "cli/session_recording_settle_test.go:TestABurstOfOutputIsRecordedOnceItSettles",
	"session_idle_timeout_s":                        "server/coverage_more4_test.go:TestSweepIdleDisconnectsIdleWorker",
	"session_persistence.previous_scrollback_lines": "capturestate/store_test.go:TestTheStoreIsMadeInTheDirectoryNamed",
	"session_retention_s":                           "server/routes_extra_test.go:TestSweeps",
	"sessions.ephemeral":                            "cli/registry_create_fields_test.go:TestAnEphemeralSessionGoesWithItsLastViewer",
}

// Every setting that is applied has its proof, and none has one that is not.
func TestEveryAppliedSettingIsProven(t *testing.T) {
	proofs := allProofs(t)
	for name, support := range settingSupports {
		_, here := proofs[name]
		elsewhere, there := provenByOthers[name]
		if here && there || (here || there) != (support.handling == settingApplied) {
			t.Errorf("%s is %s: proven here %t, elsewhere %t", name, support.handling, here, there)
		}
		if there {
			file, test, _ := strings.Cut(elsewhere, ":")
			text, err := os.ReadFile(filepath.Join("..", file))
			if err != nil || !strings.Contains(string(text), "func "+test+"(t *testing.T)") {
				t.Errorf("%s: there is no %s", name, elsewhere)
			}
		}
	}
	for name := range proofs {
		if _, known := settingSupports[name]; !known {
			t.Errorf("%s is no setting", name)
		}
	}
}

func allProofs(t *testing.T) map[string]func(*testing.T) proof {
	t.Helper()
	all := map[string]func(*testing.T) proof{}
	for _, some := range []map[string]func(*testing.T) proof{authProofs, webhookProofs, serverProofs, sessionProofs} {
		for name, one := range some {
			if _, twice := all[name]; twice {
				t.Errorf("%s has two proofs", name)
			}
			all[name] = one
		}
	}
	return all
}

func TestSettingsDoWhatTheTableSays(t *testing.T) {
	for name, build := range allProofs(t) {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			p := build(t)
			var got [2]any
			for i, doc := range []document{p.given, over(p.given, p.set)} {
				p.awaited = p.answers[i] != nil && p.answers[i] != false
				p.refusable = p.answers[i] == notStarted
				got[i] = p.answer(t, doc)
			}
			if !reflect.DeepEqual(got, p.answers) || reflect.DeepEqual(got[0], got[1]) {
				t.Errorf("without it and with it: %#v, want %#v", got, p.answers)
			}
		})
	}
}

func TestProofServerDelay(t *testing.T) {
	if d, err := proofServerDelay("", false); d != 0 || err != nil {
		t.Fatalf("unset delay: %v, %v", d, err)
	}
	for value, ms := range map[string]int{"1": 1, "100": 100, "1000": 1000} {
		if d, err := proofServerDelay(value, true); d != time.Duration(ms)*time.Millisecond || err != nil {
			t.Fatalf("delay %q: %v, %v", value, d, err)
		}
	}
	for _, value := range []string{"", "0", "-1", "1001", "1.5", "bad", " 50", "1s", "65537"} {
		if _, err := proofServerDelay(value, true); err == nil {
			t.Errorf("accepted delay %q", value)
		}
	}
}
