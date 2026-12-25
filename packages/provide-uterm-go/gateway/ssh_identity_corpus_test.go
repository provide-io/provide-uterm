//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/auth"
)

type sshIdentityRow struct {
	Name        string   `json:"name"`
	Resolver    bool     `json:"resolver"`
	Requests    []string `json:"requests"`
	AcceptedKey *string  `json:"accepted_key"`
	Identity    *struct {
		Subject string `json:"subject"`
	} `json:"identity"`
}

// corpusResolver knows alice and bob, by the fingerprints of the keys the test
// generated for them, and nobody else.
type corpusResolver map[string]string

func (r corpusResolver) Resolve(_ context.Context, fp string, _ []byte, _ string) (*auth.ResolvedIdentity, error) {
	if name := r[fp]; name == "alice" || name == "bob" {
		return &auth.ResolvedIdentity{Subject: "user:" + name}, nil
	}
	return nil, nil
}

// switchingKey probes as one key and signs as another: the client marshals its
// key for the probe, for the acknowledgement, and once more for the signed
// request.
type switchingKey struct {
	ssh.PublicKey
	signed ssh.PublicKey
	calls  int
}

func (k *switchingKey) Marshal() []byte {
	k.calls++
	if k.calls > 2 {
		return k.signed.Marshal()
	}
	return k.PublicKey.Marshal()
}

// scriptedSigner sends the probe of one key and then whatever the row asks for.
type scriptedSigner struct {
	pub    ssh.PublicKey
	signer ssh.Signer
	kind   string
}

func (s *scriptedSigner) PublicKey() ssh.PublicKey { return s.pub }

func (s *scriptedSigner) Sign(rand io.Reader, data []byte) (*ssh.Signature, error) {
	if s.kind == "" {
		return nil, errors.New("the client only has the .pub file")
	}
	sig, err := s.signer.Sign(rand, data)
	if err == nil && s.kind == "badsig" {
		sig.Blob[0] ^= 0xff
	}
	return sig, err
}

// clientAuthFor builds the client's authentication methods for a row. The x/crypto client
// always probes before it signs, so "a signed key without a probe" is sent with
// its probe; the server runs the same callback for either request.
func clientAuthFor(requests []string, keys map[string]ssh.Signer) []ssh.AuthMethod {
	var methods []ssh.AuthMethod
	var offer *scriptedSigner
	for _, request := range requests {
		kind, name, _ := strings.Cut(request, ":")
		switch kind {
		case "password":
			methods = append(methods, ssh.Password("anything"))
		case "keyboard-interactive":
			methods = append(methods, ssh.KeyboardInteractive(
				func(string, string, []string, []bool) ([]string, error) { return nil, nil }))
		default:
			if offer == nil {
				offer = &scriptedSigner{pub: keys[name].PublicKey()}
				methods = append(methods, ssh.PublicKeys(offer))
			}
			if kind != "probe" {
				offer.kind, offer.signer = kind, keys[name]
				offer.pub = &switchingKey{PublicKey: offer.pub, signed: keys[name].PublicKey()}
			}
		}
	}
	return methods
}

// TestSSHGatewayIdentityCorpus replays security_identity_golden.json's
// ssh_gateway rows over a real handshake: only a key that signed the session
// speaks for the client.
func TestSSHGatewayIdentityCorpus(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", "provide-uterm-ts", "testdata", "security_identity_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []sshIdentityRow `json:"ssh_gateway"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("no ssh_gateway rows")
	}
	keys := map[string]ssh.Signer{}
	resolver := corpusResolver{}
	for _, name := range []string{"alice", "bob", "mallory"} {
		keys[name] = newClientSigner(t)
		resolver[ssh.FingerprintSHA256(keys[name].PublicKey())] = name
	}
	for _, row := range corpus.Rows {
		t.Run(row.Name, func(t *testing.T) {
			gw := &SshWsGateway{WSURL: "ws://x/ws"}
			if row.Resolver {
				gw.KeyResolver = resolver
			}
			perms, connected := handshake(t, gw, clientAuthFor(row.Requests, keys))
			// x/crypto drops the connection on a signature that does not verify,
			// where asyncssh lets the client go on to another method.
			badSignature := strings.Contains(strings.Join(row.Requests, " "), "badsig:")
			if connected == badSignature {
				t.Fatalf("connected = %v", connected)
			}
			frame := identityFrameFromPermissions(perms)
			if row.Identity == nil {
				if frame != nil {
					t.Fatalf("identity = %v, want none", frame)
				}
				return
			}
			if frame["subject"] != row.Identity.Subject ||
				frame["fingerprint"] != ssh.FingerprintSHA256(keys[*row.AcceptedKey].PublicKey()) {
				t.Fatalf("identity = %v, want %+v signed by %s", frame, row.Identity, *row.AcceptedKey)
			}
		})
	}
}

// handshake authenticates one client and returns the permissions it ended with.
func handshake(t *testing.T, gw *SshWsGateway, methods []ssh.AuthMethod) (*ssh.Permissions, bool) {
	t.Helper()
	cfg, err := gw.serverConfig()
	if err != nil {
		t.Fatal(err)
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close() //nolint:errcheck
	done := make(chan struct{})
	go func() {
		defer close(done)
		client, err := ssh.Dial("tcp", ln.Addr().String(), &ssh.ClientConfig{
			User: "user", Auth: methods, HostKeyCallback: ssh.InsecureIgnoreHostKey(), //nolint:gosec // test server
		})
		if err == nil {
			_ = client.Close()
		}
	}()
	defer func() { <-done }()
	conn, err := ln.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close() //nolint:errcheck
	server, _, _, err := ssh.NewServerConn(conn, cfg)
	if err != nil {
		return nil, false
	}
	return server.Permissions, true
}
