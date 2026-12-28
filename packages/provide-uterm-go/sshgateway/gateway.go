//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sshgateway

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"net/netip"
	"sync"
	"sync/atomic"
	"time"

	"golang.org/x/crypto/ssh"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/colors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gateway"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
)

const (
	maxKeysTried = 6
	maxShells    = 10
	// unansweredKeepalives is how many intervals a client has to answer.
	unansweredKeepalives = 3
	keepaliveRequest     = "keepalive@openssh.com"
	fingerprintOf        = "fingerprint"
	typedChunkBytes      = 32 * 1024
	acceptAgain          = time.Second
)

// signatures are those a key may prove itself with. Never "ssh-rsa", which is RSA with
// SHA-1.
var signatures = []string{
	ssh.KeyAlgoED25519, ssh.KeyAlgoSKED25519,
	ssh.KeyAlgoECDSA256, ssh.KeyAlgoECDSA384, ssh.KeyAlgoECDSA521, ssh.KeyAlgoSKECDSA256,
	ssh.KeyAlgoRSASHA512, ssh.KeyAlgoRSASHA256,
}

// errKeyRefused is for the client's next key; why it is refused went out as a banner.
var errKeyRefused = errors.New("the key is refused")

// Gateway serves SSH in front of a server: public keys alone, and a shell alone.
type Gateway struct {
	server  *Server
	keys    *Keys
	doorway doorway

	login, keepalive time.Duration
	patience         patience
}

// New is the gateway with those keys in front of server.
func New(server *Server, keys *Keys) *Gateway {
	return &Gateway{
		server: server, keys: keys,
		login: 30 * time.Second, keepalive: 30 * time.Second, patience: usualPatience,
	}
}

// Serve lets people in at listener until ctx ends, and returns when all have gone. It
// closes listener.
func (g *Gateway) Serve(ctx context.Context, listener net.Listener) error {
	stop := context.AfterFunc(ctx, func() { _ = listener.Close() })
	defer stop()
	var visitors sync.WaitGroup
	defer visitors.Wait()
	for {
		conn, err := listener.Accept()
		switch {
		case ctx.Err() != nil:
			return nil
		case errors.Is(err, net.ErrClosed):
			return err
		case err != nil:
			// Too many open files, say, which passes.
			diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Warn("gateway_accept_failed")
			select {
			case <-ctx.Done():
			case <-time.After(acceptAgain):
			}
			continue
		}
		visitors.Go(func() { g.receive(ctx, conn) })
	}
}

// receive is one connection, from its first byte to its last.
func (g *Gateway) receive(ctx context.Context, conn net.Conn) {
	defer func() { _ = conn.Close() }()
	address := addressOf(conn.RemoteAddr())
	if !g.doorway.come(address) {
		diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Warn("gateway_too_many_connections")
		return
	}
	waiting := true
	defer func() { g.doorway.leave(address, waiting) }()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	defer context.AfterFunc(ctx, func() { _ = conn.Close() })()

	_ = conn.SetDeadline(time.Now().Add(g.login))
	client, channels, requests, err := ssh.NewServerConn(conn, g.config(ctx, conn, address))
	if err != nil {
		diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Info("gateway_not_logged_in")
		return
	}
	_ = conn.SetDeadline(time.Time{})
	g.doorway.loggedIn(address)
	waiting = false
	visitor := Visitor{Fingerprint: client.Permissions.Extensions[fingerprintOf], Address: address.String()}
	diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Info("gateway_logged_in")

	go ssh.DiscardRequests(requests) // which refuses all of them: no forwarding
	go g.keepAlive(ctx, client)
	c := &connection{gateway: g, client: client, visitor: visitor}
	var shells sync.WaitGroup
	defer shells.Wait()
	defer cancel()
	for channel := range channels {
		if channel.ChannelType() != "session" {
			_ = channel.Reject(ssh.Prohibited, "there is a shell here and nothing else")
			continue
		}
		if c.shells.Load() >= maxShells {
			_ = channel.Reject(ssh.ResourceShortage, "too many shells")
			continue
		}
		c.shells.Add(1)
		shells.Go(func() {
			defer c.shells.Add(-1)
			c.shell(ctx, channel)
		})
	}
}

// keepAlive ends a connection whose client does not answer any more.
func (g *Gateway) keepAlive(ctx context.Context, client ssh.Conn) {
	ticks := time.NewTicker(g.keepalive)
	defer ticks.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticks.C:
		}
		late := time.AfterFunc(unansweredKeepalives*g.keepalive, func() { _ = client.Close() })
		_, _, err := client.SendRequest(keepaliveRequest, true, nil)
		late.Stop()
		if err != nil {
			return
		}
	}
}

// config is how one connection logs in. The permissions of a key say which it is, and
// the library returns those of the key whose signature was good: one that is only offered
// says nothing about who is there, for anybody can offer any public key.
func (g *Gateway) config(ctx context.Context, conn net.Conn, address netip.Addr) *ssh.ServerConfig {
	tried := map[string]error{}
	config := &ssh.ServerConfig{
		PublicKeyAuthAlgorithms: signatures,
		MaxAuthTries:            maxKeysTried,
		PublicKeyCallback: func(_ ssh.ConnMetadata, key ssh.PublicKey) (*ssh.Permissions, error) {
			fingerprint := ssh.FingerprintSHA256(key)
			refused, seen := tried[fingerprint]
			if !seen {
				if len(tried) >= maxKeysTried {
					// The library counts refusals alone, and not keys that are offered.
					_ = conn.Close()
					return nil, errKeyRefused
				}
				refused = g.whyRefused(ctx, key, Visitor{Fingerprint: fingerprint, Address: address.String()})
				tried[fingerprint] = refused
			}
			if refused != nil {
				return nil, refused
			}
			return &ssh.Permissions{Extensions: map[string]string{fingerprintOf: fingerprint}}, nil
		},
	}
	config.AddHostKey(g.keys.hostSigner())
	return config
}

// whyRefused is nil for a key that may log in; else its text goes to the client.
func (g *Gateway) whyRefused(ctx context.Context, key ssh.PublicKey, visitor Visitor) error {
	banner := func(format string, args ...any) error {
		return &ssh.BannerError{Err: errKeyRefused, Message: fmt.Sprintf(format, args...) + "\r\n"}
	}
	if _, err := sshkeytext.Parse(string(ssh.MarshalAuthorizedKey(key))); err != nil {
		return banner("The key %s cannot be used here: %v", visitor.Fingerprint, err)
	}
	known, err := g.server.IsKnown(ctx, visitor)
	switch {
	case errors.Is(err, ErrNoSSHLogin):
		return banner("%s", noSSHLogin)
	case err != nil:
		return banner("%s", cannotAsk)
	case !known:
		return banner("The key %s is not known here, or its holder has not signed in for a while.\r\n"+
			"Sign in and look at %s", visitor.Fingerprint, g.server.keysPage())
	}
	return nil
}

// connection is one that is logged in.
type connection struct {
	gateway *Gateway
	client  *ssh.ServerConn
	visitor Visitor
	shells  atomic.Int32

	mu          sync.Mutex
	environment allowance // of all its shells
}

func (c *connection) takes(name, value string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.environment.take(name, value)
}

type ptyRequest struct {
	Term                         string
	Columns, Rows, Width, Height uint32
	Modes                        string
}

type windowChange struct{ Columns, Rows, Width, Height uint32 }

type variable struct{ Name, Value string }

// shell is one terminal of a visitor: a shell, and nothing but a shell.
func (c *connection) shell(ctx context.Context, offered ssh.NewChannel) {
	channel, requests, err := offered.Accept()
	if err != nil {
		return
	}
	ctx, cancel := context.WithCancel(ctx)
	var visiting sync.WaitGroup
	defer visiting.Wait()
	defer cancel()
	var (
		rows            atomic.Int64
		term, colorTerm string
		hasPTY, started bool
	)
	resize := func(columns, high uint32) {
		_, taken := window(columns, high)
		rows.Store(int64(taken))
	}
	for request := range requests {
		done, begin := false, func() {}
		switch request.Type {
		case "env":
			if started {
				break
			}
			var one variable
			done = ssh.Unmarshal(request.Payload, &one) == nil
			if !c.takes(one.Name, one.Value) {
				diagnostics.GetLogger(ctx, "provide.uterm.sshgateway").Warn("gateway_too_much_environment")
				_ = c.client.Close()
				return
			}
			if one.Name == "COLORTERM" {
				colorTerm = one.Value
			}
		case "pty-req":
			var pty ptyRequest
			if !hasPTY && !started && ssh.Unmarshal(request.Payload, &pty) == nil {
				hasPTY, done, term = true, true, pty.Term
				resize(pty.Columns, pty.Rows)
			}
		case "window-change":
			var now windowChange
			if done = ssh.Unmarshal(request.Payload, &now) == nil; done {
				resize(now.Columns, now.Rows)
			}
		case "shell":
			if !started {
				started, done = true, true
				mode := colors.ColorMode(gateway.DeriveColormode(term, map[string]string{"COLORTERM": colorTerm}))
				if mode == "" {
					mode = colors.ModePassthrough
				}
				begin = func() {
					visiting.Go(func() {
						c.visit(ctx, channel, mode, func() int { return int(rows.Load()) })
					})
				}
			}
		}
		if request.WantReply {
			_ = request.Reply(done, nil)
		}
		begin()
	}
}

func (c *connection) visit(ctx context.Context, channel ssh.Channel, mode colors.ColorMode, rows func() int) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	typed := make(chan []byte)
	go readInto(ctx, channel, typed)
	v := &visit{
		server: c.gateway.server, visitor: c.visitor, patience: c.gateway.patience,
		terminal: &terminal{typed: typed, rows: rows, colorMode: mode, write: func(data []byte) error {
			_, err := channel.Write(data)
			return err
		}},
	}
	status := v.run(ctx, c.client.User())
	_, _ = channel.SendRequest("exit-status", false, ssh.Marshal(struct{ Status uint32 }{uint32(status)}))
	_ = channel.Close()
}

// readInto passes on what comes, and closes typed at its end. It is one read at a time:
// who types faster than the server takes it is slowed down by the window of the channel.
func readInto(ctx context.Context, from io.Reader, typed chan<- []byte) {
	defer close(typed)
	chunk := make([]byte, typedChunkBytes)
	for {
		count, err := from.Read(chunk)
		if count > 0 {
			select {
			case typed <- bytes.Clone(chunk[:count]):
			case <-ctx.Done():
				return
			}
		}
		if err != nil {
			return
		}
	}
}
