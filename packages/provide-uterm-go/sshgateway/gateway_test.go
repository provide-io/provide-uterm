//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/ed25519"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/rsa"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/netip"
	"os"
	"strings"
	"sync"
	"testing"
	"time"

	ptel "github.com/provide-io/provide-telemetry/go"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
)

const loopback = "127.0.0.1"

// front is a gateway at a port of its own, before a desk.
type front struct {
	*desk
	keys    *Keys
	gateway *Gateway
	address string
	stop    context.CancelFunc
	ended   chan error
}

func newFront(t *testing.T, change func(*Gateway)) *front {
	t.Helper()
	keys := newKeys(t)
	d := newDesk(t, keys)
	gateway := New(newServer(t, d.URL, keys), keys)
	gateway.patience = brisk
	if change != nil {
		change(gateway)
	}
	listener, err := net.Listen("tcp", net.JoinHostPort(loopback, "0"))
	if err != nil {
		t.Fatal(err)
	}
	ctx, stop := context.WithCancel(context.Background())
	f := &front{desk: d, keys: keys, gateway: gateway, address: listener.Addr().String(), stop: stop, ended: make(chan error, 1)}
	go func() { f.ended <- gateway.Serve(ctx, listener) }()
	t.Cleanup(func() {
		stop()
		select {
		case err := <-f.ended:
			if err != nil {
				t.Errorf("gateway shutdown: %v", err)
			}
		case <-time.After(20 * time.Second):
			t.Error("the gateway does not end")
		}
	})
	return f
}

func signer(t *testing.T, key any, err error) ssh.Signer {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
	made, err := ssh.NewSignerFromKey(key)
	if err != nil {
		t.Fatal(err)
	}
	return made
}

func newKey(t *testing.T) ssh.Signer {
	t.Helper()
	_, key, err := ed25519.GenerateKey(rand.Reader)
	return signer(t, key, err)
}

// onlyKnows makes the desk know those keys alone.
func (f *front) onlyKnows(keys ...ssh.Signer) {
	known := map[string]bool{}
	for _, key := range keys {
		known[ssh.FingerprintSHA256(key.PublicKey())] = true
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	f.known = func(fingerprint string) string { return fmt.Sprintf(`{"known":%t}`, known[fingerprint]) }
}

// connects logs in; banners are what the client is told meanwhile.
func (f *front) connects(t *testing.T, user string, auth ...ssh.AuthMethod) (client *ssh.Client, banners []string, err error) {
	t.Helper()
	client, err = ssh.Dial("tcp", f.address, &ssh.ClientConfig{
		User: user, Auth: auth, HostKeyCallback: ssh.FixedHostKey(f.keys.hostSigner().PublicKey()), Timeout: 20 * time.Second,
		BannerCallback: func(message string) error {
			banners = append(banners, message)
			return nil
		},
	})
	if err == nil {
		t.Cleanup(func() { _ = client.Close() })
	}
	return client, banners, err
}

func (f *front) in(t *testing.T, user string, keys ...ssh.Signer) *ssh.Client {
	t.Helper()
	client, banners, err := f.connects(t, user, ssh.PublicKeys(keys...))
	if err != nil {
		t.Fatal(err, banners)
	}
	return client
}

// shell is a client's shell and what it shows.
type shell struct {
	*ssh.Session
	in io.WriteCloser

	mu    sync.Mutex
	shown bytes.Buffer
}

func (s *shell) Write(data []byte) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.shown.Write(data)
}

func (s *shell) text() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.shown.String()
}

func (s *shell) shows(t *testing.T, text string) {
	t.Helper()
	for end := time.Now().Add(20 * time.Second); !strings.Contains(s.text(), text); time.Sleep(time.Millisecond) {
		if time.Now().After(end) {
			t.Fatalf("no %q in %q", text, s.text())
		}
	}
}

func openShell(t *testing.T, client *ssh.Client, before func(*ssh.Session)) *shell {
	t.Helper()
	session, err := client.NewSession()
	if err != nil {
		t.Fatal(err)
	}
	s := &shell{Session: session}
	session.Stdout = s
	if s.in, err = session.StdinPipe(); err != nil {
		t.Fatal(err)
	}
	if before != nil {
		before(session)
	}
	if err := session.Shell(); err != nil {
		t.Fatal(err)
	}
	return s
}

func exitStatus(err error) int {
	var exit *ssh.ExitError
	if errors.As(err, &exit) {
		return exit.ExitStatus()
	}
	if err != nil {
		return -1
	}
	return 0
}

func TestAKnownKeyOpensTheSessionThatTheUserNameSays(t *testing.T) {
	f := newFront(t, nil)
	key := newKey(t)
	f.onlyKnows(key)
	f.opens(script{says: []string{"hello "}, until: "ls\r", code: 1000}.open)
	s := openShell(t, f.in(t, "logs", newKey(t), key), nil)
	s.shows(t, greeting+"hello ")
	if _, err := s.in.Write([]byte("ls\r")); err != nil {
		t.Error(err)
	}
	if err := s.Wait(); err != nil {
		t.Error(err)
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	last := f.passes[len(f.passes)-1]
	if last.Fingerprint != ssh.FingerprintSHA256(key.PublicKey()) || last.Address != loopback || f.sessions[0] != "logs" {
		t.Errorf("%+v", last)
	}
}

func TestEveryKindOfKeyThatIsTakenGetsIn(t *testing.T) {
	f := newFront(t, nil)
	made := func(key any, err error) ssh.Signer { return signer(t, key, err) }
	big, err := rsa.GenerateKey(rand.Reader, sshkeytext.MinRSABits)
	for name, key := range map[string]ssh.Signer{
		"P-256": made(ecdsa.GenerateKey(elliptic.P256(), rand.Reader)), "P-384": made(ecdsa.GenerateKey(elliptic.P384(), rand.Reader)),
		"P-521": made(ecdsa.GenerateKey(elliptic.P521(), rand.Reader)), "RSA": made(big, err),
	} {
		if _, banners, err := f.connects(t, "", ssh.PublicKeys(key)); err != nil {
			t.Error(name, err, banners)
		}
	}
	// A signature with SHA-1 is none.
	old, err := ssh.NewSignerWithAlgorithms(made(big, nil).(ssh.AlgorithmSigner), []string{ssh.KeyAlgoRSA})
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := f.connects(t, "", ssh.PublicKeys(old)); err == nil {
		t.Error("ssh-rsa got in")
	}
}

func TestNothingButAKnownKeyLogsIn(t *testing.T) {
	f := newFront(t, nil)
	known, guess := newKey(t), "guess"
	f.onlyKnows(known)
	for name, auth := range map[string]ssh.AuthMethod{
		"password": ssh.Password(guess),
		"questions": ssh.KeyboardInteractive(func(string, string, []string, []bool) ([]string, error) {
			return []string{guess}, nil
		}),
	} {
		if _, banners, err := f.connects(t, "logs", auth); err == nil || banners != nil {
			t.Error(name, banners)
		}
	}
	if _, _, err := f.connects(t, "logs"); err == nil {
		t.Error("nothing got in")
	}
	short, err := rsa.GenerateKey(rand.Reader, 2048)
	small := signer(t, short, err)
	stranger := newKey(t)
	certificate := &ssh.Certificate{
		Key:             stranger.PublicKey(),
		CertType:        ssh.UserCert,
		ValidPrincipals: []string{"logs"},
		ValidBefore:     ssh.CertTimeInfinity,
	}
	if err := certificate.SignCert(rand.Reader, known); err != nil {
		t.Fatal(err)
	}
	certified, err := ssh.NewCertSigner(certificate, stranger)
	if err != nil {
		t.Fatal(err)
	}
	for name, tc := range map[string]struct {
		key  ssh.Signer
		said string
	}{
		"a stranger": {stranger, "The key " + ssh.FingerprintSHA256(stranger.PublicKey()) +
			" is not known here, or its holder has not signed in for a while.\r\nSign in and look at " + f.URL + "/app/ssh-keys\r\n"},
		"a short key":   {small, "The key " + ssh.FingerprintSHA256(small.PublicKey()) + " cannot be used here: "},
		"a certificate": {certified, " cannot be used here: "},
	} {
		if _, banners, err := f.connects(t, "logs", ssh.PublicKeys(tc.key)); err == nil || len(banners) != 1 || !strings.Contains(banners[0], tc.said) {
			t.Error(name, err, banners)
		}
	}
	for answer, said := range map[string]string{"503 {}": cannotAsk, "404 {}": noSSHLogin} {
		f.mu.Lock()
		f.known = func(string) string { return answer }
		f.mu.Unlock()
		if _, banners, err := f.connects(t, "logs", ssh.PublicKeys(known)); err == nil || len(banners) != 1 || banners[0] != said+"\r\n" {
			t.Error(answer, err, banners)
		}
	}
}

// forged offers one key and signs with another.
type forged struct{ ssh.Signer }

func (f forged) Sign(random io.Reader, _ []byte) (*ssh.Signature, error) {
	return f.Signer.Sign(random, []byte("something else"))
}

func TestThePublicHalfOfAKeyProvesNothing(t *testing.T) {
	f := newFront(t, nil)
	if _, _, err := f.connects(t, "logs", ssh.PublicKeys(forged{newKey(t)})); err == nil {
		t.Error("it got in")
	}
	// Whoever offers one key and signs with another is the holder of the other.
	known, mine := newKey(t), newKey(t)
	offers := func() ssh.AuthMethod {
		return ssh.PublicKeysCallback(func() ([]ssh.Signer, error) { return []ssh.Signer{forgedLater{known}, mine}, nil })
	}
	f.onlyKnows(known)
	if _, _, err := f.connects(t, "logs", offers()); err == nil {
		t.Error("it got in")
	}
}

// forgedLater is a key that is offered, and of which the client has only the public half.
type forgedLater struct{ ssh.Signer }

func (forgedLater) Sign(io.Reader, []byte) (*ssh.Signature, error) {
	return nil, errors.New("there is no private half")
}

func TestTheSeventhKeyEndsTheConnection(t *testing.T) {
	f := newFront(t, nil)
	known := newKey(t)
	f.onlyKnows(known)
	strangers := make([]ssh.Signer, maxKeysTried)
	for i := range strangers {
		strangers[i] = newKey(t)
	}
	f.in(t, "logs", append(strangers[:maxKeysTried-1:maxKeysTried-1], known)...)
	_, banners, err := f.connects(t, "logs", ssh.PublicKeys(append(strangers, known)...))
	// The gateway closes the connection when the next distinct key is offered.
	if !errors.Is(err, io.EOF) || len(banners) != maxKeysTried {
		t.Fatal(err, len(banners))
	}
	for i, key := range strangers {
		if !strings.Contains(banners[i], ssh.FingerprintSHA256(key.PublicKey())) {
			t.Errorf("unexpected refusal at position %d", i+1)
		}
	}
}

func TestOfKeysThatAreOnlyOfferedThereAreSixAsWell(t *testing.T) {
	keys := newKeys(t)
	d := newDesk(t, keys)
	gateway := New(newServer(t, d.URL, keys), keys)
	mine, theirs := net.Pipe()
	defer func() { _ = theirs.Close() }()
	config := gateway.config(t.Context(), mine, netip.MustParseAddr(here.Address))
	for range maxKeysTried {
		key := newKey(t).PublicKey()
		for range 2 {
			if permissions, err := config.PublicKeyCallback(nil, key); err != nil || permissions.Extensions[fingerprintOf] != ssh.FingerprintSHA256(key) {
				t.Fatal(err)
			}
		}
	}
	if _, err := config.PublicKeyCallback(nil, newKey(t).PublicKey()); !errors.Is(err, errKeyRefused) {
		t.Error(err)
	}
	if _, err := mine.Write([]byte("x")); err == nil {
		t.Error("the connection is still open")
	}
	if len(d.passes) != maxKeysTried {
		t.Error(len(d.passes))
	}
}

func TestOnlyAShellIsToBeHad(t *testing.T) {
	f := newFront(t, nil)
	client := f.in(t, "", newKey(t))
	for name, wish := range map[string]func(*ssh.Session) error{
		"a command":   func(s *ssh.Session) error { return s.Start("id") },
		"a subsystem": func(s *ssh.Session) error { return s.RequestSubsystem("sftp") },
		"a second terminal": func(s *ssh.Session) error {
			_ = s.RequestPty("xterm", 3, 80, nil)
			return s.RequestPty("xterm", 3, 80, nil)
		},
		"an unreadable size": func(s *ssh.Session) error { return refusedRequest(s, "window-change", "x") },
		"an unreadable name": func(s *ssh.Session) error { return refusedRequest(s, "env", "x") },
		"a second shell":     func(s *ssh.Session) error { _ = s.Shell(); return refusedRequest(s, "shell", "") },
	} {
		session, err := client.NewSession()
		if err != nil {
			t.Fatal(err)
		}
		if wish(session) == nil {
			t.Error(name, "is to be had")
		}
		_ = session.Close()
	}
	if _, err := client.Dial("tcp", f.address); err == nil {
		t.Error("it forwards")
	}
	if listener, err := client.Listen("tcp", net.JoinHostPort(loopback, "0")); err == nil {
		t.Error("it listens at", listener.Addr())
	}
	openShell(t, client, nil).shows(t, asked)
}

func refusedRequest(session *ssh.Session, name, payload string) error {
	done, err := session.SendRequest(name, true, []byte(payload))
	if err == nil && !done {
		err = errors.New("refused")
	}
	return err
}

func TestTheTerminalSaysWhatItIs(t *testing.T) {
	f := newFront(t, nil)
	client := f.in(t, "build", newKey(t))
	red := "\x1b[38;2;255;0;0mx"
	for _, tc := range []struct{ term, colorTerm, shown string }{
		{"xterm", "", "\x1b[31mx"}, {"xterm-256color", "", "\x1b[38;5;196mx"}, {"xterm", "truecolor", red}, {"", "", red}, {"tmux", "", red},
	} {
		f.opens(bye(red, framed(t, map[string]any{"type": "snapshot", "screen": "a"})))
		s := openShell(t, client, func(session *ssh.Session) {
			if tc.colorTerm != "" {
				if err := session.Setenv("COLORTERM", tc.colorTerm); err != nil {
					t.Error(err)
				}
			}
			if tc.term != "" {
				if err := session.RequestPty(tc.term, 24, 80, nil); err != nil {
					t.Error(err)
				}
				if err := session.WindowChange(2, 80); err != nil {
					t.Error(err)
				}
			}
		})
		if err := s.Wait(); err != nil {
			t.Error(err)
		}
		rows := 2
		if tc.term == "" {
			rows = 0
		}
		if want := greeting + tc.shown + strings.Repeat("\r\n", rows) + preamble + "a"; s.text() != want {
			t.Errorf("%v: %q", tc, s.text())
		}
	}
}

func TestWhoIsNotLetInAnyMoreIsToldSoWithAStatus(t *testing.T) {
	f := newFront(t, nil)
	f.opens(script{code: 4403, reason: "this SSH key was removed"}.open)
	s := openShell(t, f.in(t, "build", newKey(t)), nil)
	if code := exitStatus(s.Wait()); code != 1 || !strings.HasSuffix(s.text(), "this SSH key was removed\r\n") {
		t.Errorf("%d %q", code, s.text())
	}
	// And the end of what is typed ends a visit too.
	s = openShell(t, f.in(t, "", newKey(t)), nil)
	s.shows(t, asked)
	_ = s.in.Close()
	if code := exitStatus(s.Wait()); code != 0 {
		t.Error(code)
	}
}

func TestAConnectionThatIsLostEndsItsVisits(t *testing.T) {
	f := newFront(t, nil)
	f.opens(script{says: []string{"here"}, until: "never"}.open)
	client := f.in(t, "build", newKey(t))
	openShell(t, client, nil).shows(t, "here")
	_ = client.Close()
	for end := time.Now().Add(20 * time.Second); ; time.Sleep(time.Millisecond) {
		f.gateway.doorway.mu.Lock()
		connections, waiting := f.gateway.doorway.connections, len(f.gateway.doorway.waiting)
		f.gateway.doorway.mu.Unlock()
		if connections == 0 && waiting == 0 {
			break
		}
		if time.Now().After(end) {
			t.Fatal(connections, waiting)
		}
	}
}

func TestWhoTypesFasterThanTheServerTakesItIsSlowedDown(t *testing.T) {
	f := newFront(t, nil)
	more := make(chan struct{})
	f.opens(func(t *testing.T, w http.ResponseWriter, r *http.Request) {
		<-more
		script{until: "the end", code: 1000}.open(t, w, r)
	})
	s := openShell(t, f.in(t, "build", newKey(t)), nil)
	written := make(chan error, 1)
	go func() {
		_, err := s.in.Write(append(bytes.Repeat([]byte("a"), 4<<20), "the end"...))
		written <- err
	}()
	select {
	case err := <-written:
		close(more)
		t.Fatalf("write returned before the reader was released: %v", err)
	case <-time.After(200 * time.Millisecond):
	}
	close(more)
	if err := <-written; err != nil {
		t.Error(err)
	}
	if err := s.Wait(); err != nil {
		t.Error(err)
	}
}

func TestALogHasNoWholeFingerprint(t *testing.T) {
	log := &shell{}
	if _, err := ptel.SetupTelemetry(ptel.WithLogOutput(log)); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := ptel.ShutdownTelemetry(context.Background()); err != nil {
			t.Error(err)
		}
	})
	f, key := newFront(t, nil), newKey(t)
	f.in(t, "", key)
	whole := ssh.FingerprintSHA256(key.PublicKey())
	log.shows(t, "gateway_logged_in")
	if strings.Contains(log.text(), whole) || strings.Contains(log.text(), "SHA256:") || strings.Contains(log.text(), "127.0.0.1") {
		t.Error(log.text())
	}
}

func TestWhatIsTypedToNobodyIsDropped(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	typed := make(chan []byte)
	readInto(ctx, strings.NewReader("ls"), typed)
	if _, open := <-typed; open {
		t.Error("it goes on")
	}
}

// --- limits ---

func TestWhoDoesNotLogInIsNotWaitedFor(t *testing.T) {
	f := newFront(t, func(g *Gateway) { g.login = 300 * time.Millisecond })
	conn, err := net.Dial("tcp", f.address)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = conn.Close() }()
	_ = conn.SetReadDeadline(time.Now().Add(20 * time.Second))
	if said, err := io.ReadAll(conn); err != nil && errors.Is(err, os.ErrDeadlineExceeded) || !strings.HasPrefix(string(said), "SSH-2.0-") {
		t.Error(string(said), err)
	}
	// Whoever is logged in stays.
	client := f.in(t, "", newKey(t))
	time.Sleep(2 * f.gateway.login)
	openShell(t, client, nil).shows(t, asked)
}

func TestThereIsRoomForSoManyWhoWait(t *testing.T) {
	f := newFront(t, nil)
	key := newKey(t)
	waiting := []net.Conn{}
	first := make([]byte, 4)
	for range maxWaitingPerPlace {
		conn, err := net.Dial("tcp", f.address)
		if err != nil {
			t.Fatal(err)
		}
		defer func() { _ = conn.Close() }()
		if _, err := io.ReadFull(conn, first); err != nil || string(first) != "SSH-" {
			t.Fatal(string(first), err)
		}
		waiting = append(waiting, conn)
	}
	late, err := net.Dial("tcp", f.address)
	if err != nil {
		t.Fatal(err)
	}
	if said, _ := io.ReadAll(late); len(said) != 0 {
		t.Errorf("%q", said)
	}
	_ = waiting[0].Close()
	// Whoever has logged in waits no more, and so makes room for the next.
	for range 3 {
		for end := time.Now().Add(20 * time.Second); ; time.Sleep(time.Millisecond) {
			if _, _, err := f.connects(t, "", ssh.PublicKeys(key)); err == nil {
				break
			}
			if time.Now().After(end) {
				t.Fatal("there is no room")
			}
		}
	}
}

func TestAConnectionHasSoManyShells(t *testing.T) {
	f := newFront(t, nil)
	client := f.in(t, "", newKey(t))
	shells := []*shell{}
	for range maxShells {
		shells = append(shells, openShell(t, client, nil))
	}
	if _, err := client.NewSession(); err == nil {
		t.Error("one too many")
	}
	shells[1].shows(t, asked)
	_ = shells[0].Close()
	for end := time.Now().Add(20 * time.Second); ; time.Sleep(time.Millisecond) {
		if _, err := client.NewSession(); err == nil {
			break
		}
		if time.Now().After(end) {
			t.Fatal("there is no room")
		}
	}
}

func withStartupVariables(t *testing.T, client *ssh.Client, count int) *shell {
	t.Helper()
	return openShell(t, client, func(session *ssh.Session) {
		for range count {
			if err := session.Setenv("LANG", "C"); err != nil {
				t.Fatal(err)
			}
		}
	})
}

func TestAConnectionTakesSoMuchOfAnEnvironment(t *testing.T) {
	f := newFront(t, nil)
	for _, tc := range []struct {
		bytes, times, shells int
		ends                 bool
	}{
		{0, 32, 1, false}, {0, 33, 1, true}, {1023, 1, 1, false}, {1024, 1, 1, true}, {511, 2, 1, false},
		// It is the whole connection that has so much, in however many shells.
		{0, 16, 2, false}, {0, 17, 2, true},
	} {
		client, shells := f.in(t, "", newKey(t)), []*shell{}
		send := func(session *ssh.Session) error {
			for range tc.times {
				if err := session.Setenv("A", strings.Repeat("x", tc.bytes)); err != nil {
					return err
				}
			}
			return nil
		}
		for i := range tc.shells {
			if tc.ends && i == tc.shells-1 {
				session, err := client.NewSession()
				if err != nil {
					t.Fatal(err)
				}
				if send(session) == nil {
					t.Fatalf("accepted too many startup variables: %+v", tc)
				}
				break
			}
			s := openShell(t, client, func(session *ssh.Session) {
				if err := send(session); err != nil {
					t.Fatal(err)
				}
			})
			shells = append(shells, s)
		}
		if tc.ends {
			ended := make(chan struct{})
			go func() {
				_ = client.Wait()
				close(ended)
			}()
			select {
			case <-ended:
			case <-time.After(20 * time.Second):
				t.Errorf("%+v: it goes on", tc)
			}
			continue
		}
		for _, s := range shells {
			s.shows(t, asked)
		}
	}
}

// silent is a client that answers no request.
type silent struct {
	ssh.Conn
	asked  chan string
	closed chan struct{}
	once   sync.Once
}

func (s *silent) SendRequest(name string, wantReply bool, _ []byte) (bool, []byte, error) {
	s.asked <- fmt.Sprint(name, wantReply)
	<-s.closed
	return false, nil, io.EOF
}

func (s *silent) Close() error {
	s.once.Do(func() { close(s.closed) })
	return nil
}

func TestAClientThatDoesNotAnswerIsGone(t *testing.T) {
	f := newFront(t, func(g *Gateway) { g.keepalive = 5 * time.Millisecond })
	client := &silent{asked: make(chan string, 1), closed: make(chan struct{})}
	f.gateway.keepAlive(t.Context(), client)
	if name := <-client.asked; name != "keepalive@openssh.comtrue" {
		t.Error(name)
	}
	<-client.closed
	// One that does answer stays.
	answering := f.in(t, "", newKey(t))
	time.Sleep(20 * f.gateway.keepalive)
	openShell(t, answering, nil).shows(t, asked)
}

func TestTheGatewayEndsWithItsProgram(t *testing.T) {
	f := newFront(t, nil)
	client := f.in(t, "", newKey(t))
	openShell(t, client, nil).shows(t, asked)
	f.stop()
	if err := <-f.ended; err != nil {
		t.Error(err)
	}
	f.ended <- nil
	if client.Wait() == nil {
		t.Error("the connection is open")
	}
}

// moody is a listener whose Accept fails.
type moody struct {
	net.Listener
	faults []error
	after  func()
}

func (m *moody) Accept() (net.Conn, error) {
	if len(m.faults) == 0 {
		m.after()
		return nil, errors.New("too many open files")
	}
	next := m.faults[0]
	m.faults = m.faults[1:]
	return nil, next
}

func (*moody) Close() error { return nil }

func TestAFaultOfTheListenerIsWaitedOut(t *testing.T) {
	g := New(nil, nil)
	if err := g.Serve(t.Context(), &moody{faults: []error{errors.New("too many open files"), net.ErrClosed}}); !errors.Is(err, net.ErrClosed) {
		t.Error(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	if err := g.Serve(ctx, &moody{after: cancel}); err != nil {
		t.Error(err)
	}
	ctx, cancel = context.WithCancel(t.Context())
	time.AfterFunc(20*time.Millisecond, cancel)
	if err := g.Serve(ctx, &moody{after: func() {}}); err != nil {
		t.Error(err)
	}
}

// refusing is a channel that the client has closed before it was accepted.
type refusing struct{ ssh.NewChannel }

func (refusing) Accept() (ssh.Channel, <-chan *ssh.Request, error) { return nil, nil, io.EOF }

func TestAChannelThatIsGoneIsNoShell(_ *testing.T) {
	(&connection{}).shell(context.Background(), refusing{})
}
