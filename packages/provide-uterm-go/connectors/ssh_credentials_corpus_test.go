//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/json"
	"encoding/pem"
	"errors"
	"net"
	"os"
	"path/filepath"
	"slices"
	"sync/atomic"
	"testing"
	"time"

	"golang.org/x/crypto/ssh"
)

// sshOffers is what a client signed in with before it was refused.
type sshOffers struct {
	keys, methods []string
	password      *string
}

// startRefusingSSHServer accepts one connection, refuses every credential and
// reports what was offered.
func startRefusingSSHServer(t *testing.T, names map[string]string) (int, <-chan sshOffers) {
	t.Helper()
	_, private, _ := ed25519.GenerateKey(rand.Reader)
	hostKey, err := ssh.NewSignerFromKey(private)
	if err != nil {
		t.Fatal(err)
	}
	refused := errors.New("refused")
	offers := sshOffers{keys: []string{}}
	cfg := &ssh.ServerConfig{
		MaxAuthTries: 20,
		AuthLogCallback: func(_ ssh.ConnMetadata, method string, _ error) {
			offers.methods = append(offers.methods, method)
		},
		PublicKeyCallback: func(_ ssh.ConnMetadata, key ssh.PublicKey) (*ssh.Permissions, error) {
			offers.keys = append(offers.keys, names[ssh.FingerprintSHA256(key)])
			return nil, refused
		},
		PasswordCallback: func(_ ssh.ConnMetadata, password []byte) (*ssh.Permissions, error) {
			text := string(password)
			offers.password = &text
			return nil, refused
		},
	}
	cfg.AddHostKey(hostKey)
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan sshOffers, 1)
	go func() {
		if conn, err := listener.Accept(); err == nil {
			_, _, _, _ = ssh.NewServerConn(conn, cfg)
			_ = conn.Close()
		}
		done <- offers
	}()
	t.Cleanup(func() { _ = listener.Close() })
	return listener.Addr().(*net.TCPAddr).Port, done
}

// TestSSHCredentialsCorpus replays security_connectors_golden.json: a session
// signs in with what it was configured with, though the server's own user has a
// default key in ~/.ssh and an ssh-agent.
func TestSSHCredentialsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_connectors_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name       string
			Password   *string
			ClientKeys []string `json:"client_keys"`
			Offered    struct {
				Agent, Kerberos bool
				Keys            []string
				Password        *string
			}
		} `json:"ssh_credentials"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("ssh_credentials has no rows")
	}

	names, material := map[string]string{}, map[string]string{}
	for _, name := range []string{"server-default", "session-a", "session-b"} {
		public, private, _ := ed25519.GenerateKey(rand.Reader)
		key, err := ssh.NewPublicKey(public)
		if err != nil {
			t.Fatal(err)
		}
		block, err := ssh.MarshalPrivateKey(private, "")
		if err != nil {
			t.Fatal(err)
		}
		names[ssh.FingerprintSHA256(key)] = name
		material[name] = string(pem.EncodeToMemory(block))
	}
	// A unix socket path is limited to about a hundred characters.
	home, err := os.MkdirTemp("", "uterm")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(home) })
	t.Setenv("HOME", home)
	if err := os.Mkdir(filepath.Join(home, ".ssh"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, ".ssh", "id_ed25519"), []byte(material["server-default"]), 0o600); err != nil {
		t.Fatal(err)
	}
	var agentAsked atomic.Bool
	socket := filepath.Join(home, "agent")
	agent, err := net.Listen("unix", socket)
	if err != nil {
		t.Skipf("no unix socket at %s: %v", socket, err)
	}
	defer func() { _ = agent.Close() }()
	go func() {
		for {
			conn, err := agent.Accept()
			if err != nil {
				return
			}
			agentAsked.Store(true)
			_ = conn.Close()
		}
	}()
	t.Setenv("SSH_AUTH_SOCK", socket)

	for _, row := range corpus.Rows {
		port, done := startRefusingSSHServer(t, names)
		config := map[string]any{"host": "127.0.0.1", "port": port, "insecure_no_host_check": true}
		if row.Password != nil { // pragma: allowlist secret
			config["password"] = *row.Password // pragma: allowlist secret
		}
		var keys []any
		for _, name := range row.ClientKeys {
			keys = append(keys, material[name])
		}
		if keys != nil {
			config["client_keys"] = keys // pragma: allowlist secret
		}
		connector, err := newSSH("sess-1", "Demo", config)
		if err != nil {
			t.Fatal(err)
		}
		if err := connector.Start(context.Background()); err == nil {
			t.Errorf("%s: signed in", row.Name)
		}
		offers := sshOffers{keys: []string{}}
		if row.Password != nil || keys != nil { // pragma: allowlist secret
			select {
			case offers = <-done:
			case <-time.After(10 * time.Second):
				t.Fatalf("%s: never signed in", row.Name)
			}
		}
		if !slices.Equal(offers.keys, row.Offered.Keys) {
			t.Errorf("%s: offered keys %v, want %v", row.Name, offers.keys, row.Offered.Keys)
		}
		if (offers.password == nil) != (row.Offered.Password == nil) || // pragma: allowlist secret
			offers.password != nil && *offers.password != *row.Offered.Password { // pragma: allowlist secret
			t.Errorf("%s: offered password %v, want %v", row.Name, offers.password, row.Offered.Password)
		}
		if slices.Contains(offers.methods, "gssapi-with-mic") != row.Offered.Kerberos {
			t.Errorf("%s: methods %v", row.Name, offers.methods)
		}
		if agentAsked.Load() != row.Offered.Agent {
			t.Errorf("%s: asked the agent = %v", row.Name, agentAsked.Load())
		}
	}
}
