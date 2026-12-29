//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/coder/websocket"
	"golang.org/x/crypto/ssh"
)

const lastWords = "last words"

func telnetToOneThatGoes(t *testing.T, reset bool) ConnectionTransport {
	t.Helper()
	host, port := startTCPServer(t, func(conn net.Conn) {
		_, _ = conn.Write([]byte(lastWords))
		time.Sleep(50 * time.Millisecond)
		if reset {
			_ = conn.(*net.TCPConn).SetLinger(0)
		}
		_ = conn.Close()
	})
	tr := NewTelnetTransport()
	if err := tr.Connect(t.Context(), host, port, ConnectOptions{}); err != nil {
		t.Fatal(err)
	}
	return tr
}

func sshToOneThatGoes(t *testing.T) ConnectionTransport {
	t.Helper()
	host, port := startTCPServer(t, func(conn net.Conn) {
		_, private, _ := ed25519.GenerateKey(rand.Reader)
		signer, _ := ssh.NewSignerFromKey(private)
		cfg := &ssh.ServerConfig{NoClientAuth: true}
		cfg.AddHostKey(signer)
		_, chans, reqs, err := ssh.NewServerConn(conn, cfg)
		if err != nil {
			return
		}
		go ssh.DiscardRequests(reqs)
		for asked := range chans {
			ch, requests, err := asked.Accept()
			if err != nil {
				return
			}
			for req := range requests {
				_ = req.Reply(true, nil)
				if req.Type == "shell" {
					_, _ = ch.Write([]byte(lastWords))
					_ = ch.Close()
				}
			}
		}
	})
	tr := NewSSHTransport()
	opts := ConnectOptions{SSH: SSHOptions{User: "u", Password: "pw", InsecureSkipHostKeyVerify: true}} // pragma: allowlist secret
	if err := tr.Connect(t.Context(), host, port, opts); err != nil {
		t.Fatal(err)
	}
	return tr
}

func websocketToOneThatGoes(t *testing.T) ConnectionTransport {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if conn, err := websocket.Accept(w, r, nil); err == nil {
			_ = conn.Write(r.Context(), websocket.MessageText, []byte(lastWords))
			_ = conn.CloseNow()
		}
	}))
	t.Cleanup(srv.Close)
	return connectWS(t, srv)
}

// typeUntilItFails sends to a peer that has gone, whose last words nobody has read yet.
func typeUntilItFails(t *testing.T, tr ConnectionTransport) {
	t.Helper()
	for range 100 {
		time.Sleep(20 * time.Millisecond)
		if tr.Send(t.Context(), []byte("x")) != nil {
			return
		}
	}
	t.Fatal("nothing told that the peer has gone")
}

func TestTheLastWordsAreReadAfterAFailedSend(t *testing.T) {
	for name, peer := range map[string]func(*testing.T) ConnectionTransport{
		"telnet, closed": func(t *testing.T) ConnectionTransport { return telnetToOneThatGoes(t, false) },
		"telnet, reset":  func(t *testing.T) ConnectionTransport { return telnetToOneThatGoes(t, true) },
		"ssh":            sshToOneThatGoes,
		"websocket":      websocketToOneThatGoes,
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			tr := peer(t)
			typeUntilItFails(t, tr)
			said := ""
			var data []byte
			var err error
			for err == nil {
				data, err = tr.Receive(t.Context(), 4, time.Second)
				said += string(data)
			}
			if said != lastWords || tr.IsConnected() {
				t.Errorf("%q, then %v, connected %t", said, err, tr.IsConnected())
			}
		})
		t.Run(name+", and nobody reads", func(t *testing.T) {
			t.Parallel()
			tr := peer(t)
			typeUntilItFails(t, tr)
			if !tr.IsConnected() {
				t.Fatal("it ended before it was read")
			}
			for deadline := time.Now().Add(LastOutputFor + 5*time.Second); tr.IsConnected(); time.Sleep(10 * time.Millisecond) {
				if time.Now().After(deadline) {
					t.Fatal("it is not given up")
				}
			}
		})
	}
}

// What a failed send leaves behind ends its own connection, not the one after it.
func TestAFailedSendLeavesTheNextConnectionAlone(t *testing.T) {
	t.Parallel()
	tr := telnetToOneThatGoes(t, false)
	typeUntilItFails(t, tr)
	done := make(chan struct{})
	host, port := startTCPServer(t, func(conn net.Conn) {
		<-done
		_ = conn.Close()
	})
	defer close(done)
	if err := tr.Connect(t.Context(), host, port, ConnectOptions{}); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = tr.Disconnect(context.Background()) }()
	time.Sleep(LastOutputFor + 200*time.Millisecond)
	if !tr.IsConnected() {
		t.Error("the next connection was ended")
	}
}
