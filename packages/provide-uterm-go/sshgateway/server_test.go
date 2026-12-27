//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"bytes"
	"context"
	"encoding/pem"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	ptel "github.com/provide-io/provide-telemetry/go"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
)

func TestAPassGoesToNoUnsafeAddress(t *testing.T) {
	keys := newKeys(t)
	for _, address := range []string{
		"http://uterm.example.com", "ftp://uterm.example.com", "uterm.example.com", "", "https://", "http://192.0.2.1:8080",
	} {
		if _, err := NewServer(address, officeID, keys.Pass, ""); err == nil {
			t.Errorf("%q is taken", address)
		}
	}
	if _, err := NewServer("http://uterm.example.com", officeID, keys.Pass, ""); !errors.Is(err, errUnsafeAddress) {
		t.Error(err)
	}
	for _, id := range []string{"", "-a", "Office", strings.Repeat("a", 64)} {
		if _, err := NewServer("https://uterm.example.com", id, keys.Pass, ""); err == nil || !strings.Contains(err.Error(), "a gateway's id is") {
			t.Errorf("%q: %v", id, err)
		}
	}
	server, err := NewServer("https://UTERM.example.com:443/below//", officeID, keys.Pass, "")
	if err != nil {
		t.Fatal(err)
	}
	if server.URL() != "https://uterm.example.com/below" || server.keysPage() != server.URL()+"/app/ssh-keys" {
		t.Error(server.URL(), server.keysPage())
	}
}

func TestEachQuestionCarriesAPassOfItsOwn(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys).opens(bye())
	d.known = func(fingerprint string) string { return fmt.Sprintf(`{"known":%t}`, fingerprint == here.Fingerprint) }
	server := newServer(t, d.URL, keys)
	for range 2 {
		if known, err := server.IsKnown(t.Context(), here); !known || err != nil {
			t.Error(known, err)
		}
	}
	if known, err := server.IsKnown(t.Context(), Visitor{Fingerprint: "SHA256:" + strings.Repeat("B", 42) + "A", Address: here.Address}); known || err != nil {
		t.Error(known, err)
	}
	person, err := server.Person(t.Context(), here)
	if err != nil || !reflect.DeepEqual(person, &Person{"alice", "operator", []Session{{"build", "Build machine"}, {"logs", "logs"}}}) {
		t.Error(person, err)
	}
	socket, err := server.openTerminal(t.Context(), here, "logs")
	if err != nil {
		t.Fatal(err)
	}
	_ = socket.CloseNow()
	acts, ids := []string{}, map[string]bool{}
	for _, pass := range d.passes {
		acts = append(acts, pass.Act)
		ids[pass.ID] = true
	}
	want := []string{gatewaypass.ActKey, gatewaypass.ActKey, gatewaypass.ActKey, gatewaypass.ActSessions, gatewaypass.ActOpen}
	if !reflect.DeepEqual(acts, want) || len(ids) != len(want) {
		t.Error(acts, len(ids))
	}
}

func TestWhatIsNoAnswerIsNeverTakenForAYes(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys)
	server := newServer(t, d.URL, keys)
	long := `{"known":true,"x":"` + strings.Repeat("x", maxAnswerBytes) + `"}`
	for answer, want := range map[string]error{
		`{"known":1}`: ErrNoAnswer, `{}`: ErrNoAnswer, `[true]`: ErrNoAnswer, `true`: ErrNoAnswer, ``: ErrNoAnswer, `{`: ErrNoAnswer,
		"{\"known\":true,\"x\":\"\xff\"}": ErrNoAnswer, long: ErrNoAnswer,
		`401 {"known":true}`: ErrNoAnswer, `503 {"known":true}`: ErrNoAnswer, `429 {"known":true}`: ErrNoAnswer,
		`307 {"known":true}`: ErrNoAnswer, `404 {"detail":"Not Found"}`: ErrNoSSHLogin,
	} {
		d.known = func(string) string { return answer }
		if known, err := server.IsKnown(t.Context(), here); known || !errors.Is(err, want) || (want == ErrNoAnswer) == errors.Is(err, ErrNoSSHLogin) {
			t.Errorf("%.60s: %v %v", answer, known, err)
		}
	}
	for answer, want := range map[string]error{
		`401 {}`: ErrNotLetIn, `503 ` + alice: ErrNoAnswer, `[]`: ErrNoAnswer, `nonsense`: ErrNoAnswer, `404 {}`: ErrNoSSHLogin,
		`{"subject":5,"role":"viewer","sessions":[]}`:                                         ErrNoAnswer,
		`{"subject":"a","sessions":[]}`:                                                       ErrNoAnswer,
		`{"subject":"a","role":"viewer","sessions":null}`:                                     ErrNoAnswer,
		`{"subject":"a","role":"viewer","sessions":["a"]}`:                                    ErrNoAnswer,
		`{"subject":"a","role":"viewer","sessions":[{"session_id":"a"}]}`:                     ErrNoAnswer,
		`{"subject":"a","role":"viewer","sessions":[{"session_id":"a","display_name":null}]}`: ErrNoAnswer,
	} {
		d.person = answer
		if person, err := server.Person(t.Context(), here); person != nil || !errors.Is(err, want) {
			t.Errorf("%.60s: %v %v", answer, person, err)
		}
	}
}

func TestAnAnswerMayBeLongButIsNeverCompressed(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys)
	server := newServer(t, d.URL, keys)
	d.known = func(string) string {
		start := `{"known":true,"x":"`
		return start + strings.Repeat("x", maxAnswerBytes-len(start)-2) + `"}`
	}
	if known, err := server.IsKnown(t.Context(), here); !known || err != nil {
		t.Error(err)
	}
	var asked http.Header
	encoding, body := "gzip", `{"known":true}`
	plain := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked = r.Header.Clone()
		w.Header().Set("Content-Encoding", encoding)
		if encoding == "" {
			w.Header().Set("Content-Length", "1000") // more than will come
		}
		_, _ = w.Write([]byte(body))
	}))
	defer plain.Close()
	server = newServer(t, plain.URL, keys)
	for _, encoding = range []string{"gzip", "br", ""} {
		if _, err := server.IsKnown(t.Context(), here); !errors.Is(err, ErrNoAnswer) {
			t.Errorf("%q: %v", encoding, err)
		}
	}
	if asked.Get("Accept-Encoding") != noEncoding || asked.Get("Content-Type") != "" {
		t.Error(asked)
	}
	encoding = noEncoding
	if known, err := server.IsKnown(t.Context(), here); !known || err != nil {
		t.Error(err)
	}
}

func TestAServerThatIsNotThereGivesNoAnswer(t *testing.T) {
	keys, log := newKeys(t), &bytes.Buffer{}
	if _, err := ptel.SetupTelemetry(ptel.WithLogOutput(log)); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := ptel.ShutdownTelemetry(context.Background()); err != nil {
			t.Error(err)
		}
	})
	gone := httptest.NewServer(http.NotFoundHandler())
	server := newServer(t, gone.URL, keys)
	gone.Close()
	if _, err := server.IsKnown(t.Context(), here); !errors.Is(err, ErrNoAnswer) {
		t.Error(err)
	}
	if _, err := server.Person(t.Context(), here); !errors.Is(err, ErrNoAnswer) {
		t.Error(err)
	}
	if _, err := server.openTerminal(t.Context(), here, "a"); !errors.Is(err, ErrNoAnswer) {
		t.Error(err)
	}
	if text := log.String(); !strings.Contains(text, "gateway_no_answer") || !strings.Contains(text, "gateway_no_terminal") ||
		strings.Contains(text, gatewaypass.Scheme) {
		t.Error(text)
	}
	// What cannot be asked at all is not asked.
	for _, bad := range []struct {
		method string
		body   any
	}{{"no method", nil}, {http.MethodPost, func() {}}} {
		if _, _, err := Ask(t.Context(), server.client, bad.method, gone.URL, "", bad.body); !errors.Is(err, ErrNoAnswer) {
			t.Error(err)
		}
	}
}

func TestAProxyOfTheEnvironmentGetsNoPass(t *testing.T) {
	keys := newKeys(t)
	client, err := HTTPClient("")
	if err != nil {
		t.Fatal(err)
	}
	if client.Transport.(*http.Transport).Proxy != nil {
		t.Error("a proxy is asked")
	}
	d := newDesk(t, keys)
	if status, answer, err := Ask(t.Context(), client, http.MethodPost, d.URL+"/nowhere", "Bearer x", map[string]any{"a": 1}); err == nil {
		t.Error(status, answer)
	}
}

func TestTheCertificateIsCheckedAtEveryDoor(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys)
	private := httptest.NewTLSServer(d.Config.Handler)
	defer private.Close()
	d.verifier.Audience = private.URL
	ca := filepath.Join(t.TempDir(), "ca.pem")
	content := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: private.Certificate().Raw})
	if err := os.WriteFile(ca, content, 0o600); err != nil {
		t.Fatal(err)
	}
	trusting, err := NewServer(private.URL, officeID, keys.Pass, ca)
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		server *Server
		want   error
	}{{newServer(t, private.URL, keys), ErrNoAnswer}, {trusting, nil}} {
		d.opens(bye())
		if _, err := tc.server.IsKnown(t.Context(), here); !errors.Is(err, tc.want) {
			t.Error(err)
		}
		if _, err := tc.server.Person(t.Context(), here); !errors.Is(err, tc.want) {
			t.Error(err)
		}
		if _, err := tc.server.openTerminal(t.Context(), here, "a"); !errors.Is(err, tc.want) {
			t.Error(err)
		}
	}
	if _, err := NewServer(private.URL, officeID, keys.Pass, ca+".not"); !errors.Is(err, os.ErrNotExist) {
		t.Error(err)
	}
	if err := os.WriteFile(ca, []byte("nothing"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := NewServer(private.URL, officeID, keys.Pass, ca); err == nil || err.Error() != ca+" holds no certificate" {
		t.Error(err)
	}
}
