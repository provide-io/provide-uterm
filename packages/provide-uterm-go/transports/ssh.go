//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"net"
	"strconv"
	"sync"
	"time"

	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/knownhosts"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

// SSHTransport is an SSH client implementing ConnectionTransport, using the
// canonical golang.org/x/crypto/ssh library. It requests a PTY, opens an
// interactive shell, and pipes bytes over stdin/stdout.
//
// Host-key policy mirrors the security posture of the Python SSH module, which
// refuses insecure defaults: Connect fails closed unless the caller supplies a
// known_hosts file or explicitly opts into InsecureSkipHostKeyVerify.
//
// Deviation from Python: the Python transports/ssh.py is a *server* (asyncssh
// SSHServer + stream adapters); there is no client there. This is a canonical
// client written against the same interface as the other transports.
type SSHTransport struct {
	mu      sync.Mutex
	client  *ssh.Client
	session *ssh.Session
	stdin   io.WriteCloser

	rxCh    chan []byte
	closed  chan struct{} // closed by readLoop when stdout ends
	quit    chan struct{} // closed by Disconnect to unblock a parked readLoop
	end     *TransportClose
	remnant []byte
}

// sshExitWait bounds how long readLoop waits, after stdout ends, for the
// peer's exit-status/exit-signal. A peer that sends EOF but keeps the channel
// open would otherwise hold the close report back indefinitely.
const sshExitWait = 500 * time.Millisecond

// sshWaiter is the part of *ssh.Session readLoop needs: Wait returns the
// remote command's exit status once the channel closes.
type sshWaiter interface {
	Wait() error
}

// sshExitReason renders the result of session.Wait as a close reason:
// "exit status N", "signal NAME", or "" when the peer reported neither.
func sshExitReason(err error) string {
	if err == nil {
		return "exit status 0"
	}
	var exitErr *ssh.ExitError
	if !errors.As(err, &exitErr) {
		return ""
	}
	if sig := exitErr.Signal(); sig != "" {
		return "signal " + sig
	}
	return fmt.Sprintf("exit status %d", exitErr.ExitStatus())
}

// waitExitReason waits up to limit for w's exit status and renders it with
// sshExitReason, or returns "" if it does not arrive in time.
func waitExitReason(w sshWaiter, limit time.Duration) string {
	result := make(chan error, 1)
	go func() { result <- w.Wait() }()
	timer := time.NewTimer(limit)
	defer timer.Stop()
	select {
	case err := <-result:
		return sshExitReason(err)
	case <-timer.C:
		return ""
	}
}

// closeFromSSHRead maps the read failure that ended the SSH stdout stream:
//   - Disconnect had already run (quit closed): local;
//   - EOF, i.e. the peer closed the channel or connection: remote, with any
//     exit status or signal as the reason;
//   - any other transport or protocol error: unknown, with the error as detail.
func closeFromSSHRead(err error, quit <-chan struct{}, w sshWaiter) TransportClose {
	select {
	case <-quit:
		return TransportClose{Initiator: CloseLocal}
	default:
	}
	if errors.Is(err, io.EOF) {
		return TransportClose{Initiator: CloseRemote, Reason: waitExitReason(w, sshExitWait)}
	}
	return CloseFromError(err, CloseUnknown)
}

// NewSSHTransport returns an unconnected SSHTransport.
func NewSSHTransport() *SSHTransport {
	return &SSHTransport{}
}

// hostKeyCallback builds the host-key verification callback per the security
// policy: explicit insecure opt-out, else known_hosts files, else fail closed.
func hostKeyCallback(o SSHOptions) (ssh.HostKeyCallback, error) {
	if o.InsecureSkipHostKeyVerify {
		return ssh.InsecureIgnoreHostKey(), nil //nolint:gosec // explicit opt-in
	}
	if len(o.KnownHostsFiles) == 0 {
		return nil, fmt.Errorf("ssh: no known_hosts files and InsecureSkipHostKeyVerify is false (refusing to trust unknown host)")
	}
	cb, err := knownhosts.New(o.KnownHostsFiles...)
	if err != nil {
		if unread := new(fs.PathError); !errors.As(err, &unread) {
			err = &SettingsError{Err: err}
		}
		return nil, fmt.Errorf("ssh: load known_hosts: %w", err)
	}
	return cb, nil
}

// authMethods assembles the auth methods from the options (key then password).
func authMethods(o SSHOptions) ([]ssh.AuthMethod, error) {
	var methods []ssh.AuthMethod
	var signers []ssh.Signer
	if len(o.Key.PrivateKeyPEM) > 0 {
		var signer ssh.Signer
		var err error
		if len(o.Key.Passphrase) > 0 {
			signer, err = ssh.ParsePrivateKeyWithPassphrase(o.Key.PrivateKeyPEM, o.Key.Passphrase)
		} else {
			signer, err = ssh.ParsePrivateKey(o.Key.PrivateKeyPEM)
		}
		if err != nil {
			return nil, fmt.Errorf("ssh: parse private key: %w", err)
		}
		signers = append(signers, signer)
	}
	signers = append(signers, o.Signers...)
	if len(signers) > 0 {
		methods = append(methods, ssh.PublicKeys(signers...))
	}
	if o.Password != "" {
		methods = append(methods, ssh.Password(o.Password))
	}
	if len(methods) == 0 {
		return nil, fmt.Errorf("ssh: no auth method (set SSHOptions.Password or SSHOptions.Key)")
	}
	return methods, nil
}

// Connect dials SSH, authenticates, requests a PTY, and starts a shell, all of it within
// opts.Timeout: a server that says nothing is given up on too.
func (t *SSHTransport) Connect(ctx context.Context, host string, port int, opts ConnectOptions) error {
	logger := diagnostics.GetLogger(ctx, "provide.uterm.transports.ssh")
	opts = opts.withDefaults()

	hkcb, err := hostKeyCallback(opts.SSH)
	if err != nil {
		return err
	}
	methods, err := authMethods(opts.SSH)
	if err != nil {
		return err
	}

	cfg := &ssh.ClientConfig{
		User:            opts.SSH.User,
		Auth:            methods,
		HostKeyCallback: hkcb,
		Timeout:         opts.Timeout,
	}

	addr := net.JoinHostPort(host, strconv.Itoa(port))
	ctx, cancel := context.WithTimeout(ctx, opts.Timeout)
	defer cancel()
	netConn, err := dialer(ctx, opts.Timeout).DialContext(ctx, "tcp", addr)
	if err != nil {
		return fmt.Errorf("failed to connect to %s: %w", addr, err)
	}
	release := closeWhenDone(ctx, netConn)
	shell, err := login(netConn, addr, cfg, opts)
	if late := release(); late != nil {
		err = fmt.Errorf("ssh login to %s: %w", addr, late)
	}
	if err != nil {
		_ = netConn.Close()
		return err
	}

	t.mu.Lock()
	t.client = shell.client
	t.session = shell.session
	t.stdin = shell.stdin
	t.rxCh = make(chan []byte)
	t.closed = make(chan struct{})
	t.quit = make(chan struct{})
	t.end = &TransportClose{}
	t.remnant = nil
	rxCh, closed, quit, end := t.rxCh, t.closed, t.quit, t.end
	t.mu.Unlock()

	go t.readLoop(shell.stdout, shell.session, rxCh, closed, quit, end)

	logger.Debug("ssh_transport connected", "host", host, "port", port, "user", opts.SSH.User)
	return nil
}

// sshShell is a shell on an SSH server, and what it is reached by.
type sshShell struct {
	client  *ssh.Client
	session *ssh.Session
	stdin   io.WriteCloser
	stdout  io.Reader
}

// login opens a shell over conn, which is the caller's to close when that fails.
func login(conn net.Conn, addr string, cfg *ssh.ClientConfig, opts ConnectOptions) (*sshShell, error) {
	sshConn, chans, reqs, err := ssh.NewClientConn(conn, addr, cfg)
	if err != nil {
		return nil, fmt.Errorf("ssh handshake to %s failed: %w", addr, err)
	}
	client := ssh.NewClient(sshConn, chans, reqs)
	session, err := client.NewSession()
	if err != nil {
		return nil, fmt.Errorf("ssh new session: %w", err)
	}
	modes := ssh.TerminalModes{ssh.ECHO: 1, ssh.TTY_OP_ISPEED: 14400, ssh.TTY_OP_OSPEED: 14400}
	if err := session.RequestPty(opts.Term, opts.Rows, opts.Cols, modes); err != nil {
		return nil, fmt.Errorf("ssh request pty: %w", err)
	}
	stdin, stdout, err := openSessionPipes(session)
	if err != nil {
		return nil, err
	}
	if err := session.Shell(); err != nil {
		return nil, fmt.Errorf("ssh shell: %w", err)
	}
	return &sshShell{client, session, stdin, stdout}, nil
}

// openSessionPipes wires the session's stdin/stdout pipes. A package variable
// only so a test can fail it on a live session: on the freshly created session
// Connect hands it, the library's own refusals (a pipe already set, or the
// session already started) cannot fire. Production always uses sessionPipes.
var openSessionPipes = sessionPipes

// sessionPipes returns the session's stdin writer and stdout reader.
func sessionPipes(session *ssh.Session) (io.WriteCloser, io.Reader, error) {
	stdin, err := session.StdinPipe()
	if err != nil {
		return nil, nil, fmt.Errorf("ssh stdin pipe: %w", err)
	}
	stdout, err := session.StdoutPipe()
	if err != nil {
		return nil, nil, fmt.Errorf("ssh stdout pipe: %w", err)
	}
	return stdin, stdout, nil
}

// readLoop pumps stdout chunks into rxCh until EOF/error or Disconnect. It
// selects on quit so a Disconnect while the loop is parked on a channel send
// does not leak the goroutine. It records how the stream ended in *end before
// closing closed, so a reader that has seen closed may read it.
func (t *SSHTransport) readLoop(stdout io.Reader, w sshWaiter, rxCh chan []byte, closed, quit chan struct{}, end *TransportClose) {
	defer close(closed)
	buf := make([]byte, 32*1024)
	for {
		n, err := stdout.Read(buf)
		if n > 0 {
			chunk := make([]byte, n)
			copy(chunk, buf[:n])
			select {
			case rxCh <- chunk:
			case <-quit:
				*end = TransportClose{Initiator: CloseLocal}
				return
			}
		}
		if err != nil {
			*end = closeFromSSHRead(err, quit, w)
			return
		}
	}
}

// Disconnect closes the session and client. Idempotent.
func (t *SSHTransport) Disconnect(ctx context.Context) error {
	t.mu.Lock()
	quit := t.quit
	t.mu.Unlock()
	t.hangUp(ctx, quit)
	return nil
}

// hangUp ends the connection that quit is of, if that is the one still.
func (t *SSHTransport) hangUp(ctx context.Context, quit chan struct{}) {
	t.mu.Lock()
	if t.quit != quit {
		t.mu.Unlock()
		return
	}
	session := t.session
	client := t.client
	t.session = nil
	t.client = nil
	t.stdin = nil
	t.quit = nil
	t.mu.Unlock()

	if quit != nil {
		close(quit) // unblock a parked readLoop goroutine
	}
	if session == nil && client == nil {
		return
	}
	if session != nil {
		_ = session.Close()
	}
	if client != nil {
		_ = client.Close()
	}
	diagnostics.GetLogger(ctx, "provide.uterm.transports.ssh").Debug("ssh_transport disconnected")
}

// Send writes data to the session stdin. A write failure is reported as a
// *TransportClosedError: the reader's close when it has already seen the
// stream end, else remote for EOF (the peer closed the channel) and unknown
// with the error as detail for anything else. After it, Receive still hands out what came
// in before, for LastOutputFor at most.
func (t *SSHTransport) Send(ctx context.Context, data []byte) error {
	t.mu.Lock()
	stdin := t.stdin
	closed, end, quit := t.closed, t.end, t.quit
	t.mu.Unlock()
	if stdin == nil {
		return fmt.Errorf("%w: ssh send", ErrNotConnected)
	}
	if _, err := stdin.Write(data); err != nil {
		tc := CloseFromError(err, CloseUnknown)
		if errors.Is(err, io.EOF) {
			tc = TransportClose{Initiator: CloseRemote}
		}
		select {
		case <-closed:
			tc = *end
		default:
		}
		time.AfterFunc(LastOutputFor, func() { t.hangUp(context.WithoutCancel(ctx), quit) })
		return closedError("send failed", tc, err)
	}
	return nil
}

// Receive returns up to maxBytes from stdout, an empty slice on timeout, or a
// *TransportClosedError carrying who closed when the stream ends.
func (t *SSHTransport) Receive(ctx context.Context, maxBytes int, timeout time.Duration) ([]byte, error) {
	t.mu.Lock()
	rxCh := t.rxCh
	closed, end := t.closed, t.end
	if rxCh == nil {
		t.mu.Unlock()
		return nil, fmt.Errorf("%w: ssh receive", ErrNotConnected)
	}
	// Serve any buffered remnant from a previous oversized message first.
	if len(t.remnant) > 0 {
		out := t.takeRemnantLocked(maxBytes)
		t.mu.Unlock()
		return out, nil
	}
	t.mu.Unlock()

	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case msg := <-rxCh:
		t.mu.Lock()
		out := t.stashAndTakeLocked(msg, maxBytes)
		t.mu.Unlock()
		return out, nil
	case <-timer.C:
		return []byte{}, nil
	case <-closed:
		_ = t.Disconnect(ctx)
		return nil, closedError("connection closed", *end, nil)
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// stashAndTakeLocked returns up to maxBytes of msg, stashing any overflow.
func (t *SSHTransport) stashAndTakeLocked(msg []byte, maxBytes int) []byte {
	if maxBytes <= 0 || len(msg) <= maxBytes {
		return msg
	}
	out := make([]byte, maxBytes)
	copy(out, msg[:maxBytes])
	t.remnant = append(t.remnant, msg[maxBytes:]...)
	return out
}

// takeRemnantLocked returns up to maxBytes from the stashed remnant.
func (t *SSHTransport) takeRemnantLocked(maxBytes int) []byte {
	if maxBytes <= 0 || len(t.remnant) <= maxBytes {
		out := t.remnant
		t.remnant = nil
		return out
	}
	out := make([]byte, maxBytes)
	copy(out, t.remnant[:maxBytes])
	t.remnant = t.remnant[maxBytes:]
	return out
}

// IsConnected reports whether the SSH session is active.
func (t *SSHTransport) IsConnected() bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.session != nil
}

// SetSize sends an SSH window-change request to resize the PTY.
func (t *SSHTransport) SetSize(_ context.Context, cols, rows int) error {
	t.mu.Lock()
	session := t.session
	t.mu.Unlock()
	if session == nil {
		return fmt.Errorf("%w: ssh set_size", ErrNotConnected)
	}
	if err := session.WindowChange(rows, cols); err != nil {
		return fmt.Errorf("ssh window change: %w", err)
	}
	return nil
}

// Compile-time assertion that SSHTransport implements ConnectionTransport.
var _ ConnectionTransport = (*SSHTransport)(nil)
