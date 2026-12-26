//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/pem"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"testing"
	"time"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshgateway"
)

// prints is what a command prints and what it says went wrong.
func prints(argv ...string) (out, fault string) {
	var printed, errors bytes.Buffer
	Execute(argv, &printed, &errors)
	return printed.String(), errors.String()
}

func TestGatewayInitSaysWhatTheServerHasToKnow(t *testing.T) {
	directory := filepath.Join(t.TempDir(), "office")
	out, fault := prints("gateway", "init", directory)
	keys, err := sshgateway.LoadKeys(directory)
	if err != nil || fault != "" {
		t.Fatal(err, fault)
	}
	lines := out[strings.Index(out, "[[auth.gateways]]"):strings.Index(out, "The fingerprint of")]
	path := filepath.Join(t.TempDir(), "server.toml")
	if err := os.WriteFile(path, []byte(lines), 0o600); err != nil {
		t.Fatal(err)
	}
	cfg, err := serverconfig.LoadServerConfig(path)
	if err != nil {
		t.Fatal(err)
	}
	if given := cfg.Auth.Gateways; len(given) != 1 || given[0].ID != "office" || given[0].PublicKey != keys.PublicPEM() {
		t.Errorf("%+v", given)
	}
	if !strings.Contains(out, ": "+keys.HostKeyFingerprint()+"\n") || !strings.HasSuffix(out, "\n"+keys.HostKeyLine()+"\n") {
		t.Error(out)
	}
	found, _ := os.ReadDir(directory)
	for _, file := range found {
		content, _ := os.ReadFile(filepath.Join(directory, file.Name()))
		if strings.Contains(out, strings.Split(string(content), "\n")[1]) {
			t.Error(file.Name(), "was printed")
		}
	}
	if out, _ = prints("gateway", "init", filepath.Join(t.TempDir(), "My Keys")); !strings.Contains(out, "\nid = \"gateway\"\n") {
		t.Error(out)
	}
	_, fault = prints("gateway", "init", directory)
	if fault != "error: "+filepath.Join(directory, "gateway_key.pem")+" is there already, and stays as it is\n" {
		t.Error(fault)
	}
	if _, fault = prints("gateway", "init", filepath.Join(path, "x")); !strings.Contains(fault, "not a directory") {
		t.Error(fault)
	}
}

func TestAGroupOfCommandsNeedsOne(t *testing.T) {
	for _, group := range []string{"gateway", "ssh-key"} {
		if _, fault := prints(group); fault != "error: the following arguments are required: ACTION\n" {
			t.Error(fault)
		}
		if _, fault := prints(group, "nonsense"); !strings.Contains(fault, `"nonsense"`) {
			t.Error(fault)
		}
	}
}

func TestGatewayRunSaysWhatIsWrongBeforeItBegins(t *testing.T) {
	directory := t.TempDir()
	if _, err := sshgateway.CreateKeys(directory); err != nil {
		t.Fatal(err)
	}
	edge := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusNotFound)
		_, _ = w.Write([]byte("{}"))
	}))
	defer edge.Close()
	taken, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = taken.Close() }()
	_, port, _ := net.SplitHostPort(taken.Addr().String())
	gone := httptest.NewServer(nil)
	gone.Close()
	for said, changed := range map[string][]string{
		"must be https":                  {"--server", "http://uterm.example.com"},
		"a gateway's id is":              {"--id", "Office"},
		"no such file":                   {"--ca", "missing.pem"},
		"no such file or directory":      {"--keys", "missing"},
		edge.URL + " has no SSH login\n": {"--server", edge.URL},
		"address already in use":         {"--port", port},
	} {
		argv := append([]string{"gateway", "run", "--server", gone.URL, "--id", "office", "--keys", directory, "--bind", "127.0.0.1"}, changed...)
		if out, fault := prints(argv...); out != "" || !strings.HasPrefix(fault, "error: ") || !strings.Contains(fault, said) {
			t.Errorf("%v: %q %q", changed, out, fault)
		}
	}
}

// printer is what a command that goes on prints.
type printer struct {
	mu   sync.Mutex
	text bytes.Buffer
}

func (p *printer) Write(data []byte) (int, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.text.Write(data)
}

func (p *printer) String() string {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.text.String()
}

func aKey(t *testing.T) (signer ssh.Signer, private []byte) {
	t.Helper()
	_, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	block, err := ssh.MarshalPrivateKey(key, "")
	if err != nil {
		t.Fatal(err)
	}
	if signer, err = ssh.NewSignerFromKey(key); err != nil {
		t.Fatal(err)
	}
	return signer, pem.EncodeToMemory(block)
}

// signedIn is somebody who is signed in at a server, with a directory for their files.
type signedIn struct{ url, token, directory string }

func (s signedIn) file(t *testing.T, key ssh.Signer, comment string) string {
	t.Helper()
	path := filepath.Join(s.directory, "id.pub")
	line := strings.TrimSpace(string(ssh.MarshalAuthorizedKey(key.PublicKey()))) + " " + comment + "\n"
	if err := os.WriteFile(path, []byte(line), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

func (s signedIn) does(argv ...string) (string, string) {
	return prints(append(append([]string{"ssh-key"}, argv...), "--server", s.url, "--token", s.token)...)
}

// TestKeysOpenSessionsThroughAGateway: the commands, a gateway and a server together.
func TestKeysOpenSessionsThroughAGateway(t *testing.T) {
	directory := filepath.Join(t.TempDir(), "office")
	keys, err := sshgateway.CreateKeys(directory)
	if err != nil {
		t.Fatal(err)
	}
	run := proof{ask: func(s *provenServer) any {
		alice := signedIn{s.url, token(document{"roles": "operator"}), s.TempDir()}
		root := signedIn{s.url, token(document{"sub": "root", "roles": "admin"}), s.TempDir()}
		key, _ := aKey(s.T)
		fingerprint := ssh.FingerprintSHA256(key.PublicKey())
		expect := func(want string, who signedIn, argv ...string) {
			s.Helper()
			if out, fault := who.does(argv...); out+fault != want {
				s.Errorf("%v: %q, want %q", argv, out+fault, want)
			}
		}
		expect("no keys\n", alice, "list")
		shown := fingerprint + "  alice on her laptop\n    alice (operator)\n"
		expect(shown, alice, "add", alice.file(s.T, key, "alice on her laptop"))
		expect(shown, alice, "list")
		expect("error: this key is registered already\n", alice, "add", alice.file(s.T, key, ""))
		expect("removed "+fingerprint+"\n", alice, "remove", fingerprint)
		expect("error: unknown SSH key\n", alice, "remove", fingerprint)
		// By its file, and with a name of its own: the comment, else that of the file.
		named := func(name string) string { return fingerprint + "  " + name + "\n    alice (operator)\n" }
		expect(named("id"), alice, "add", alice.file(s.T, key, ""))
		expect("removed "+fingerprint+"\n", alice, "remove", alice.file(s.T, key, ""))
		expect(named("work"), alice, "add", alice.file(s.T, key, "x"), "--name", "work")
		expect("removed "+fingerprint+"\n", alice, "remove", fingerprint)
		expect(named("id"), alice, "add", alice.file(s.T, key, strings.Repeat("x", 65)))

		program, _ := aKey(s.T)
		file := root.file(s.T, program, "deploy")
		given := []string{"--subject", "deploy-bot", "--role", "viewer", "--days", "30"}
		expect("error: admin role required\n", alice, append([]string{"add", file}, given...)...)
		for left := 0; left < len(given); left += 2 {
			argv := append(append([]string{"add", file}, given[:left]...), given[left+2:]...)
			expect("error: a key for somebody else needs --subject, --role and --days\n", root, argv...)
		}
		expect("error: --role must be one of viewer, operator, admin, got \"king\"\n", root,
			append(append([]string{"add", file}, given...), "--role", "king")...)
		until := time.Now().Add(30 * 24 * time.Hour).UTC().Format(time.DateOnly)
		shown = ssh.FingerprintSHA256(program.PublicKey()) + "  deploy\n    deploy-bot (viewer), until " + until + "\n"
		expect(shown, root, append([]string{"add", file}, given...)...)
		expect("no keys\n", root, "list")
		expect("error: admin role required\n", alice, "list", "--all")

		ctx, stop := context.WithCancel(context.Background())
		out, ended := &printer{}, make(chan error, 1)
		go func() {
			ended <- runGateway(ctx, &gatewayOptions{Server: s.url + "/", ID: "office", Keys: directory, Bind: "127.0.0.1"}, out)
		}()
		defer func() {
			stop()
			if err := <-ended; err != nil {
				s.Error(err)
			}
		}()
		first := regexp.MustCompile(`^uterm gateway  ssh://(\S+)  ->  ` + s.url + "\nhost key  " + regexp.QuoteMeta(keys.HostKeyFingerprint()) + "\n$")
		if !s.eventually(func() bool { return first.MatchString(out.String()) }) {
			s.Fatal(out.String())
		}
		visit(s, first.FindStringSubmatch(out.String())[1], key, func() {
			expect("removed "+fingerprint+"\n", alice, "remove", fingerprint)
		})
		return nil
	}}
	run.answer(t, document{
		"auth": document{"gateways": []any{document{"id": "office", "public_key": keys.PublicPEM()}}, "clock_skew_seconds": 0},
		"sessions": []any{document{"session_id": "lobby", "display_name": "The lobby", "visibility": "public", "auto_start": false,
			"connector_type": "shell"}},
	})
}

// visit logs in with key, opens the lobby, and is there until remove has removed the key.
func visit(s *provenServer, address string, key ssh.Signer, remove func()) {
	s.Helper()
	banner := ""
	var client *ssh.Client
	in := s.eventually(func() (ok bool) {
		var err error
		client, err = ssh.Dial("tcp", address, &ssh.ClientConfig{
			User: "", Auth: []ssh.AuthMethod{ssh.PublicKeys(key)}, HostKeyCallback: ssh.InsecureIgnoreHostKey(),
			BannerCallback: func(text string) error { banner = text; return nil },
		})
		return err == nil
	})
	if !in {
		s.Fatal(banner)
	}
	defer func() { _ = client.Close() }()
	session, err := client.NewSession()
	if err != nil {
		s.Fatal(err)
	}
	shown := &printer{}
	session.Stdout = shown
	keyboard, _ := session.StdinPipe()
	if err := session.Shell(); err != nil {
		s.Fatal(err)
	}
	shows := func(text string) {
		s.Helper()
		if !s.eventually(func() bool { return strings.Contains(shown.String(), text) }) {
			s.Fatalf("no %q in %q", text, shown)
		}
	}
	shows("Signed in as alice (operator)\r\nThe sessions you may open:\r\n   1  The lobby  (lobby)\r\nNumber, or q to leave: ")
	_, _ = io.WriteString(keyboard, "1\r")
	shows("Number, or q to leave: 1\r\n")
	if !s.eventually(func() bool { return s.hub.BrowserCount(context.Background(), "lobby") == 1 }) {
		s.Fatal("the lobby is empty")
	}
	remove()
	shows("\r\nThe server has ended this connection: ")
	var exit *ssh.ExitError
	if err := session.Wait(); !errors.As(err, &exit) || exit.ExitStatus() != 1 {
		s.Error(err)
	}
}

func TestAPrivateKeyNeverLeavesTheMachine(t *testing.T) {
	asked := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { t.Error("it was sent") }))
	defer asked.Close()
	_, private := aKey(t)
	file := filepath.Join(t.TempDir(), "id")
	if err := os.WriteFile(file, private, 0o600); err != nil {
		t.Fatal(err)
	}
	anybody := signedIn{url: asked.URL, token: "token"}
	for _, action := range []string{"add", "remove"} {
		if _, fault := anybody.does(action, file); !strings.HasPrefix(fault, "error: "+file+": ") || !strings.Contains(fault, "private") {
			t.Error(fault)
		}
		for wrong, said := range map[string]string{filepath.Join(t.TempDir(), "missing"): "no such file", t.TempDir(): "is a directory"} {
			if _, fault := anybody.does(action, wrong); !strings.Contains(fault, said) {
				t.Error(fault)
			}
		}
	}
	// And a token goes to no unsafe address.
	for _, address := range []string{"http://uterm.example.com", "ftp://127.0.0.1", "https://h/?x"} {
		if _, fault := (signedIn{url: address, token: "token"}).does("list"); !strings.HasPrefix(fault, "error: ") || strings.Contains(fault, "does not answer") {
			t.Error(address, fault)
		}
	}
	if _, fault := prints("ssh-key", "list", "--server", asked.URL, "--token-file", file+".not"); fault != "error: sign in first: give --token or --token-file\n" {
		t.Error(fault)
	}
	if _, fault := anybody.does("list", "--ca", file+".not"); !strings.Contains(fault, "no such file") {
		t.Error(fault)
	}
}

func TestWhyAnSSHKeyCommandDidNotWork(t *testing.T) {
	status, body := 0, ""
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer tok" || r.URL.Path != "/below/api/ssh-keys" {
			t.Error(r.URL.Path)
		}
		w.WriteHeader(status)
		_, _ = w.Write([]byte(body))
	}))
	defer server.Close()
	for _, tc := range []struct {
		status int
		body   string
		said   string
	}{
		{404, `{"detail":"Not Found"}`, "this server has no SSH gateway"},
		{502, `["x"]`, "the server answers 502"},
		{422, `{"detail":"a\u001b[2Jb"}`, "a[2Jb"},
		{422, `{"detail":[{"msg":"no"}]}`, `[{"msg":"no"}]`},
		{422, `{}`, "the server answers 422"},
		{200, `<html>`, server.URL + " does not answer"},
		{200, `"x"`, "the server's answer is no list of keys"},
	} {
		status, body = tc.status, tc.body
		if _, fault := (signedIn{url: server.URL + "/below/", token: "tok"}).does("list"); fault != "error: "+tc.said+"\n" {
			t.Errorf("%d %s: %q", tc.status, tc.body, fault)
		}
	}
}

func TestAKeyThatIsNotGoodAnyMoreSaysSo(t *testing.T) {
	row := func(fields document) any {
		return over(document{"fingerprint": "SHA256:x", "name": "a\x1b", "subject_id": "alice", "role": "viewer", "expires_at": nil,
			"tenant_id": nil, "refused": nil}, fields)
	}
	for want, fields := range map[string]document{
		"alice (viewer)": {}, "alice (viewer); NOT GOOD until its holder signs in": {"refused": "idle_key"},
		"alice (viewer); EXPIRED": {"refused": "expired_key"}, "alice (viewer); other": {"refused": "other"},
		"alice of acme (viewer), until 1970-01-02": {"tenant_id": "acme", "expires_at": 86400.5},
	} {
		var out bytes.Buffer
		if err := showSSHKeys(&out, []any{row(fields)}); err != nil || out.String() != "SHA256:x  a\n    "+want+"\n" {
			t.Errorf("%q %v", out.String(), err)
		}
	}
	full := failingWriter{}
	if err := showSSHKeys(full, []any{row(nil)}); err == nil {
		t.Error("it was written")
	}
	if name := keyName("", "ssh-ed25519 x", "/a/.pub"); name != ".pub" {
		t.Error(name)
	}
}
