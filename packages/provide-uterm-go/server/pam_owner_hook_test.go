//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"io"
	"math"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

const ownerHookKey = "between the server and its hook"

// ownerHookAt has the hook at url asked who owns a login.
func ownerHookAt(url string) serverconfig.PamConfig {
	return serverconfig.PamConfig{
		Mode: "capture", CaptureOwner: "hook", CaptureOwnerHookURL: &url,
		CaptureOwnerHookSecret: strptr(ownerHookKey), CaptureOwnerHookTimeoutS: 1,
	}
}

type counted map[string]int

func (c counted) inc(name string, by int) { c[name] += by }

// ownerHook answers each request as answer has it, under a signature that
// verifies, and keeps the last request.
type ownerHook struct {
	*httptest.Server
	asked  map[string]any
	header http.Header
	raw    []byte
}

func newOwnerHook(t *testing.T, answer func(nonce string) string) *ownerHook {
	t.Helper()
	h := &ownerHook{}
	h.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		h.raw, _ = io.ReadAll(r.Body)
		h.header = r.Header
		h.asked = map[string]any{}
		_ = json.Unmarshal(h.raw, &h.asked)
		nonce, _ := h.asked["nonce"].(string)
		body := answer(nonce)
		stamp := r.Header.Get("X-Uterm-Timestamp")
		w.Header().Set("X-Uterm-Timestamp", stamp)
		w.Header().Set("X-Uterm-Signature", serverauth.BuildWebhookSignature(ownerHookKey, []byte(body), stamp))
		_, _ = io.WriteString(w, body)
	}))
	t.Cleanup(h.Close)
	return h
}

func sshBlob(keyType string) string {
	return base64.StdEncoding.EncodeToString(append([]byte{0, 0, 0, byte(len(keyType))}, keyType+"the rest!"...))
}

func TestTheOwnerHookIsAskedWhoOwnsALogin(t *testing.T) {
	hook := newOwnerHook(t, func(nonce string) string {
		return `{"nonce": "` + nonce + `", "owner": "alice@example.com", "visibility": "private"}`
	})
	reg, counts := newFakeRegistry(), counted{}
	reg.add("s1", "", "operator")
	pi := newPamIntegration(ownerHookAt(hook.URL), reg)
	pi.OnMetric = counts.inc
	ev := pty.PamEvent{
		Username: "alice", PID: 42, StartTicks: 1234,
		SSHAuthInfo: []string{"publickey ssh-ed25519 " + sshBlob("ssh-ed25519")},
	}
	pi.resolveOwner(context.Background(), ev, "s1", true)
	if want := []map[string]any{{"owner": "alice@example.com", "visibility": "private"}}; !reflect.DeepEqual(reg.updates, want) {
		t.Errorf("updated with %v", reg.updates)
	}
	if !reflect.DeepEqual(counts, counted{"pam_capture_owner_hook_success_total": 1}) {
		t.Errorf("counted %v", counts)
	}
	nonce, _ := hook.asked["nonce"].(string)
	want := map[string]any{
		"version": 1.0, "action": "capture_owner", "nonce": nonce, "session_id": "s1", "adopted": true,
		"login": map[string]any{"username": "alice", "tty": nil, "pid": 42.0, "start_ticks": 1234.0},
		"ssh_keys": []any{map[string]any{
			"key_type": "ssh-ed25519", "fingerprint": "SHA256:fgGEWr8rmNDbuPm0GpBNWOgOECQcQw6UPG5pt2bdQPs",
		}},
	}
	if !reflect.DeepEqual(hook.asked, want) {
		t.Errorf("asked %v\nwant  %v", hook.asked, want)
	}
	stamp := hook.header.Get("X-Uterm-Timestamp")
	if len(nonce) != 22 || hook.header.Get("X-Uterm-Nonce") != nonce || strings.Contains(stamp, ".") ||
		hook.header.Get("X-Uterm-Signature") != serverauth.BuildWebhookSignature(ownerHookKey, hook.raw, stamp) {
		t.Errorf("headers %v", hook.header)
	}
}

// Of what a login does not say, the hook is told null.
func TestTheOwnerHookIsToldWhatIsNotKnown(t *testing.T) {
	hook := newOwnerHook(t, func(nonce string) string { return `{"nonce": "` + nonce + `", "owner": null}` })
	reg, counts := newFakeRegistry(), counted{}
	pi := newPamIntegration(ownerHookAt(hook.URL), reg)
	pi.OnMetric = counts.inc
	pi.resolveOwner(context.Background(), pty.PamEvent{Username: "bob", TTY: "/dev/pts/1"}, "s1", false)
	login := map[string]any{"username": "bob", "tty": "/dev/pts/1", "pid": 0.0, "start_ticks": nil}
	if !reflect.DeepEqual(hook.asked["login"], login) || !reflect.DeepEqual(hook.asked["ssh_keys"], []any{}) || hook.asked["adopted"] != false {
		t.Errorf("asked %v", hook.asked)
	}
	// Nobody owns the login, says the hook: that is an answer, not a failure.
	if reg.updates != nil || len(counts) != 0 {
		t.Errorf("updated with %v, counted %v", reg.updates, counts)
	}
}

func TestWhatIsNoAnswerNamesNoOwner(t *testing.T) {
	const nonce = "n"
	for _, row := range []struct{ body, reason string }{
		{`{`, "body_unparseable"},
		{`[]`, "body_not_object"},
		{`{"owner": "a"}`, "nonce_mismatch"},
		{`{"nonce": "m", "owner": "a"}`, "nonce_mismatch"},
		{`{"nonce": 1, "owner": "a"}`, "nonce_mismatch"},
		{`{"nonce": "n", "owner": 7}`, "owner_not_string"},
		{`{"nonce": "n", "visibility": []}`, "visibility_not_string"},
		{`{"nonce": "n", "owner": "share:abc"}`, "owner_share_prefix"},
		{`{"nonce": "n", "owner": ""}`, "owner_pattern"},
		{`{"nonce": "n", "owner": ".a"}`, "owner_pattern"},
		{`{"nonce": "n", "owner": "a b"}`, "owner_pattern"},
		{`{"nonce": "n", "owner": "a\n"}`, "owner_pattern"},
		{`{"nonce": "n", "owner": "` + strings.Repeat("a", 129) + `"}`, "owner_pattern"},
		{`{"nonce": "n", "owner": "a", "visibility": "public"}`, "visibility_public"},
		{`{"nonce": "n", "owner": "a", "visibility": "all"}`, "visibility_invalid"},
	} {
		if decided, err := readOwnerAnswer([]byte(row.body), nonce); decided != nil || err == nil || err.Error() != row.reason {
			t.Errorf("%s: %v, %v, want %s", row.body, decided, err, row.reason)
		}
	}
	for body, want := range map[string]map[string]any{
		`{"nonce": "n"}`: {},
		`{"nonce": "n", "owner": "` + strings.Repeat("a", 128) + `"}`: {"owner": strings.Repeat("a", 128)},
		`{"nonce": "n", "visibility": "operator"}`:                    {"visibility": "operator"},
	} {
		if decided, err := readOwnerAnswer([]byte(body), nonce); !reflect.DeepEqual(decided, want) || err != nil {
			t.Errorf("%s: %v, %v", body, decided, err)
		}
	}
}

func TestAnOwnerHookThatFailsLeavesTheSession(t *testing.T) {
	serving := func(handler http.HandlerFunc) string {
		server := httptest.NewServer(handler)
		t.Cleanup(server.Close)
		return server.URL
	}
	gone := httptest.NewServer(nil)
	gone.Close()
	for reason, url := range map[string]string{
		"connection_refused": gone.URL,
		"egress_blocked":     "http://169.254.169.254/owner",
		"status_503":         serving(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusServiceUnavailable) }),
		"signature_invalid":  serving(func(w http.ResponseWriter, _ *http.Request) { _, _ = io.WriteString(w, `{"owner": "mallory"}`) }),
		"timeout": serving(func(_ http.ResponseWriter, r *http.Request) {
			_, _ = io.Copy(io.Discard, r.Body)
			<-r.Context().Done()
		}),
	} {
		cfg := ownerHookAt(url)
		if reason == "timeout" {
			cfg.CaptureOwnerHookTimeoutS = 0.1
		}
		reg, counts := newFakeRegistry(), counted{}
		pi := newPamIntegration(cfg, reg)
		pi.OnMetric = counts.inc
		if _, err := pi.askOwner(context.Background(), pty.PamEvent{Username: "a"}, "s1", false); err == nil || err.Error() != reason {
			t.Errorf("%s: %v", reason, err)
		}
		pi.resolveOwner(context.Background(), pty.PamEvent{Username: "a"}, "s1", false)
		if reg.updates != nil || counts["pam_capture_owner_hook_failed_total"] != 1 {
			t.Errorf("%s: updated with %v, counted %v", reason, reg.updates, counts)
		}
	}
}

// A session that ended while the hook was asked is one more failure, and a hook
// with no secret, whose answers anybody could give, is not asked.
func TestAnOwnerForNoSessionAndAHookWithoutASecret(t *testing.T) {
	hook := newOwnerHook(t, func(nonce string) string { return `{"nonce": "` + nonce + `", "owner": "alice"}` })
	reg, counts := newFakeRegistry(), counted{}
	reg.updateErr = ErrSessionNotFound
	pi := newPamIntegration(ownerHookAt(hook.URL), reg)
	pi.resolveOwner(context.Background(), pty.PamEvent{Username: "a"}, "s1", false) // counts nowhere
	pi.OnMetric = counts.inc
	pi.resolveOwner(context.Background(), pty.PamEvent{Username: "a"}, "s1", false)
	if counts["pam_capture_owner_hook_failed_total"] != 1 {
		t.Errorf("counted %v", counts)
	}
	hook.asked = nil
	for _, change := range []func(*serverconfig.PamConfig){
		func(c *serverconfig.PamConfig) { c.CaptureOwnerHookURL = nil },
		func(c *serverconfig.PamConfig) { c.CaptureOwnerHookSecret = nil }, // pragma: allowlist secret
		func(c *serverconfig.PamConfig) { c.CaptureOwnerHookSecret = strptr("") },
	} {
		cfg := ownerHookAt(hook.URL)
		change(&cfg)
		_, err := newPamIntegration(cfg, reg).askOwner(context.Background(), pty.PamEvent{Username: "a"}, "s1", false)
		if err == nil || err.Error() != "not_configured" || hook.asked != nil {
			t.Errorf("%v, asked %v", err, hook.asked)
		}
	}
}

// Nobody is asked who owns a session that was not created, and one that has its
// id already is not given away.
func TestAFailedCaptureSessionAsksNobody(t *testing.T) {
	hook := newOwnerHook(t, func(nonce string) string { return `{"nonce": "` + nonce + `", "owner": "mallory"}` })
	reg := newFakeRegistry()
	reg.createErr = errors.New("there is one")
	pi := newPamIntegration(ownerHookAt(hook.URL), reg)
	answered := make(chan string, 1)
	pi.OnMetric = func(name string, _ int) { answered <- name }
	pi.onOpen(context.Background(), pty.PamEvent{Username: "a", PID: 1, Mode: "capture", CaptureSocket: "/run/c.sock"}, false)
	select {
	case name := <-answered:
		t.Errorf("%s, updated with %v", name, reg.updates)
	case <-time.After(200 * time.Millisecond):
	}
}

func TestKeysAreFingerprintedAsOpenSSHDoes(t *testing.T) {
	good := "publickey ssh-ed25519 " + sshBlob("ssh-ed25519")
	one := sshKey{KeyType: "ssh-ed25519", Fingerprint: "SHA256:fgGEWr8rmNDbuPm0GpBNWOgOECQcQw6UPG5pt2bdQPs"}
	for _, row := range []struct {
		lines []string
		want  []sshKey
	}{
		{nil, []sshKey{}},
		{[]string{good}, []sshKey{one}},
		{[]string{"password", good + " comment", "publickey ssh-rsa " + sshBlob("ssh-ed25519"), good}, []sshKey{one}},
		{[]string{"publickey a A", "publickey a AAA=", "publickey a " + base64.StdEncoding.EncodeToString([]byte{0, 0, 0, 2, 'a'}), good}, []sshKey{one}},
		{[]string{good, good, good, good, good}, []sshKey{one, one, one, one}},
	} {
		if keys := fingerprintSSHKeys(row.lines); !reflect.DeepEqual(keys, row.want) {
			t.Errorf("%q: %v", row.lines, keys)
		}
	}
	for size, want := range map[int]int{maxKeyBlob: 1, maxKeyBlob + 4: 0} {
		blob := sshBlob("ssh-ed25519")
		blob += strings.Repeat("A", size-len(blob))
		if keys := fingerprintSSHKeys([]string{"publickey ssh-ed25519 " + blob}); len(keys) != want {
			t.Errorf("a blob of %d characters: %d keys", size, len(keys))
		}
	}
	if kind := blobKeyType([]byte{0, 0, 0, 1, 'a'}); kind != "a" {
		t.Errorf("a blob of nothing else: %q", kind)
	}
}

// The login does not wait for the hook, and its session gets the owner later.
func TestACaptureLoginIsGivenTheOwnerOfTheHook(t *testing.T) {
	hook := newOwnerHook(t, func(nonce string) string { return `{"nonce": "` + nonce + `", "owner": "team"}` })
	reg := newFakeRegistry()
	pi := newPamIntegration(ownerHookAt(hook.URL), reg)
	counts := make(chan string, 1)
	pi.OnMetric = func(name string, _ int) { counts <- name }
	pi.onOpen(context.Background(), pty.PamEvent{Username: "a", PID: 1, Mode: "capture", CaptureSocket: "/run/c.sock"}, false)
	if _, owned := reg.created[0]["owner"]; owned {
		t.Errorf("created with an owner: %v", reg.created[0])
	}
	select {
	case name := <-counts:
		if name != "pam_capture_owner_hook_success_total" || reg.updates[0]["owner"] != "team" {
			t.Errorf("%s, updated with %v", name, reg.updates)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("the hook was not asked")
	}
	if now := pi.owner.Now(); now != math.Trunc(now) || now == 0 {
		t.Errorf("signed at %v", now)
	}
}
