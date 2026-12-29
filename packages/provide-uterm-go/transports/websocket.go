//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// WebSocketTransport is a WebSocket client implementing ConnectionTransport,
// ported from the Python WebSocketTransport (ws_transport.py) and the URL /
// origin / additional-header threading from websocket.py.
//
// It uses github.com/coder/websocket (the actively-maintained successor of
// nhooyr/websocket) for its context-first API and leak-free goroutine model.
//
// Deviation from Python: coder/websocket closes the connection if a Read's
// context expires (the WebSocket wire protocol cannot resume a partial read).
// To preserve Python's "empty slice on timeout, connection stays open" contract,
// this transport runs a background reader goroutine that reads whole messages
// with a long-lived context; Receive selects that channel against the timeout.
type WebSocketTransport struct {
	mu        sync.Mutex
	conn      *websocket.Conn
	url       string
	connected bool
	options   WSOptions

	baseCancel context.CancelFunc
	rxCh       chan []byte
	closed     chan struct{}
	end        *wsEnd
}

// wsCloseFrame is one WebSocket close frame: its status code and reason.
type wsCloseFrame struct {
	code   int
	reason string
}

// wsEnd records how one connection ended. sent is the close frame this side
// sent first (Disconnect), guarded by mu; close is written by readLoop before
// it closes the connection's closed channel, so a reader that has seen closed
// may read it without the lock.
type wsEnd struct {
	mu    sync.Mutex
	sent  *wsCloseFrame
	close TransportClose
}

// closeFromWSFrames attributes a WebSocket close to the side whose close frame
// came first. Port of Python's _close_from_websockets:
//   - a received frame, when none was sent or it was received first: remote,
//     with the received code and reason;
//   - otherwise a sent frame: local, with the sent code and reason;
//   - no frames at all: unknown.
func closeFromWSFrames(rcvd, sent *wsCloseFrame, rcvdThenSent bool, detail string) TransportClose {
	if rcvd != nil && (sent == nil || rcvdThenSent) {
		code := rcvd.code
		return TransportClose{Initiator: CloseRemote, Code: &code, Reason: rcvd.reason, Detail: detail}
	}
	if sent != nil {
		code := sent.code
		return TransportClose{Initiator: CloseLocal, Code: &code, Reason: sent.reason, Detail: detail}
	}
	return TransportClose{Initiator: CloseUnknown, Detail: detail}
}

// closeFromWSReadError maps the error that ended readLoop. coder/websocket
// reports a received close frame as a CloseError and answers it itself, so a
// received frame came first unless this side had already sent one.
func closeFromWSReadError(err error, sent *wsCloseFrame) TransportClose {
	var ce websocket.CloseError
	var rcvd *wsCloseFrame
	if errors.As(err, &ce) {
		rcvd = &wsCloseFrame{code: int(ce.Code), reason: ce.Reason}
	}
	return closeFromWSFrames(rcvd, sent, sent == nil, err.Error())
}

// maxMessage is the longest message that is taken, the reference's too.
const maxMessage = 1 << 20

var errHalfALogin = errors.New("the URL has a user name without a password")

// halfALogin reports whether target has a user name and no password, which the reference
// does not dial.
func halfALogin(target string) bool {
	parsed, err := url.Parse(target)
	if err != nil || parsed.User == nil {
		return false
	}
	_, has := parsed.User.Password()
	return !has
}

// NewWebSocketTransport returns an unconnected WebSocketTransport.
func NewWebSocketTransport() *WebSocketTransport {
	return &WebSocketTransport{}
}

// Connect dials the WebSocket. When opts.WS.URL is set it wins; otherwise the
// transport builds wss://host:port. Origin and additional headers are threaded
// into the handshake so a worker gating cross-origin upgrades accepts it.
func (t *WebSocketTransport) Connect(ctx context.Context, host string, port int, opts ConnectOptions) error {
	logger := diagnostics.GetLogger(ctx, "provide.uterm.transports.websocket")
	timeout := cmp.Or(opts.Timeout, time.Duration(defaults.WSOpenTimeout*float64(time.Second)))

	target := opts.WS.URL
	if target == "" {
		target = "wss://" + net.JoinHostPort(host, strconv.Itoa(port))
	}

	header := http.Header{}
	for k, v := range opts.WS.Headers {
		header[k] = append([]string(nil), v...)
	}
	if opts.WS.Origin != "" {
		header.Set("Origin", opts.WS.Origin)
	}

	if halfALogin(target) {
		return fmt.Errorf("failed to connect to %s: %w", shownURL(target), &SettingsError{Err: errHalfALogin})
	}

	dialCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	conn, resp, err := websocket.Dial(dialCtx, target, &websocket.DialOptions{
		HTTPClient: httpClient(ctx), HTTPHeader: header,
	})
	if err != nil {
		err = causeWithoutURL(err)
		if resp != nil {
			err = &HandshakeError{Status: resp.StatusCode, Err: err}
		}
		return fmt.Errorf("failed to connect to %s: %w", shownURL(target), err)
	}
	conn.SetReadLimit(maxMessage)

	baseCtx, baseCancel := context.WithCancel(context.Background())
	t.mu.Lock()
	t.conn = conn
	t.url = target
	t.connected = true
	t.options = opts.WS
	t.options.Asking = cmp.Or(t.options.Asking, wsalive.Usual())
	t.options.CloseTimeout = cmp.Or(t.options.CloseTimeout, defaults.WSCloseTimeout*time.Second)
	t.baseCancel = baseCancel
	t.rxCh = make(chan []byte)
	t.closed = make(chan struct{})
	t.end = &wsEnd{}
	incoming := &wsReader{conn: conn, options: t.options, rxCh: t.rxCh, closed: t.closed, end: t.end}
	t.mu.Unlock()

	go incoming.loop(baseCtx)

	logger.Debug("WebSocketTransport connected", "url", shownURL(target))
	return nil
}

// shownURL is target as errors and logs may show it, without its user info, query
// and fragment: any of them can hold a credential. One that cannot be read is not
// shown at all. Port of _shown_url.
func shownURL(target string) string {
	shown := egress.DisplayURL(target)
	parsed, err := url.Parse(shown)
	if err != nil || parsed.Host == "" {
		return shown
	}
	return (&url.URL{Scheme: parsed.Scheme, Host: parsed.Host, Path: parsed.Path, RawPath: parsed.RawPath}).String()
}

// causeWithoutURL is what made a dial fail. A *url.Error repeats the URL that it
// was given, and one about a URL that cannot be read quotes the part it stumbled
// over, which may be of a password.
func causeWithoutURL(err error) error {
	var quoting *url.Error
	switch {
	case !errors.As(err, &quoting):
		return err
	case quoting.Op == "parse":
		return errors.New("invalid URL")
	default:
		return quoting.Err
	}
}

// wsReader reads one connection.
type wsReader struct {
	conn    *websocket.Conn
	options WSOptions
	rxCh    chan<- []byte
	closed  chan<- struct{}
	end     *wsEnd
}

// loop reads whole messages until the connection closes or ctx is over, recording
// how the connection ended in end before closing closed.
func (r *wsReader) loop(ctx context.Context) {
	defer close(r.closed)
	for {
		kind, data, err := r.options.Asking.Read(ctx, r.conn)
		if err != nil {
			r.end.record(err)
			return
		}
		select {
		case r.rxCh <- r.taken(kind, data):
		case <-ctx.Done():
			r.end.record(ctx.Err())
			return
		}
	}
}

// taken is what Receive returns for a message.
func (r *wsReader) taken(kind websocket.MessageType, data []byte) []byte {
	if r.options.Received != nil {
		r.options.Received(len(data))
	}
	switch {
	case kind == websocket.MessageText:
		return r.options.TextFrames.bytes(data)
	case r.options.BinaryAsUTF8:
		return []byte(screen.DecodeCP437(data))
	default:
		return data
	}
}

// record stores how the connection ended, given the error that ended it.
func (e *wsEnd) record(err error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.sent == nil && errors.Is(err, wsalive.ErrUnanswered) {
		e.sent = &wsCloseFrame{code: int(websocket.StatusInternalError), reason: wsalive.Reason}
	}
	e.close = closeFromWSReadError(err, e.sent)
}

// Disconnect closes the connection. Idempotent.
func (t *WebSocketTransport) Disconnect(ctx context.Context) error {
	t.mu.Lock()
	conn := t.conn
	t.mu.Unlock()
	t.hangUp(ctx, conn)
	return nil
}

// hangUp closes conn, if that is the connection still.
func (t *WebSocketTransport) hangUp(ctx context.Context, conn *websocket.Conn) {
	t.mu.Lock()
	if t.conn != conn {
		t.mu.Unlock()
		return
	}
	cancel := t.baseCancel
	end, limit := t.end, t.options.CloseTimeout
	t.conn = nil
	t.baseCancel = nil
	t.connected = false
	t.mu.Unlock()

	if conn != nil && end != nil {
		// Record our close frame before cancelling the reader, so a reader
		// that ends now attributes the close to this side.
		end.mu.Lock()
		if end.sent == nil {
			end.sent = &wsCloseFrame{code: int(websocket.StatusNormalClosure)}
		}
		end.mu.Unlock()
	}
	if conn != nil {
		answered := make(chan struct{})
		go func() {
			defer close(answered)
			_ = conn.Close(websocket.StatusNormalClosure, "")
		}()
		select {
		case <-answered:
		case <-time.After(limit):
		}
		cancel() // the reader took the peer's answer; this cuts the connection
		diagnostics.GetLogger(ctx, "provide.uterm.transports.websocket").Debug("WebSocketTransport disconnected")
	}
}

// Send transmits data. By default it uses a TEXT frame (mirroring Python, whose
// text-based Cloudflare Worker silently drops BINARY frames); set
// WSOptions.SendBinary to force BINARY. After one that fails, Receive still hands out what
// came in before, for LastOutputFor at most.
func (t *WebSocketTransport) Send(ctx context.Context, data []byte) error {
	t.mu.Lock()
	conn := t.conn
	connected := t.connected
	binary := t.options.SendBinary
	closed, end := t.closed, t.end
	t.mu.Unlock()
	if !connected || conn == nil {
		return fmt.Errorf("%w: websocket send", ErrNotConnected)
	}

	msgType := websocket.MessageBinary
	if !binary {
		msgType, data = websocket.MessageText, []byte(screen.DecodeUTF8(data))
	}
	if err := conn.Write(ctx, msgType, data); err != nil {
		tc := TransportClose{Initiator: CloseUnknown, Detail: err.Error()}
		select {
		case <-closed:
			// The reader already saw how the connection ended; that is
			// more specific than the write failure it caused.
			tc = end.close
		default:
		}
		time.AfterFunc(LastOutputFor, func() { t.hangUp(context.WithoutCancel(ctx), conn) })
		return closedError("connection closed", tc, err)
	}
	return nil
}

// Receive returns the next whole message, an empty slice on timeout, or a
// *TransportClosedError carrying who closed when the connection drops. maxBytes is advisory and
// ignored — WebSocket is message-framed, so each read yields one whole message.
func (t *WebSocketTransport) Receive(ctx context.Context, maxBytes int, timeout time.Duration) ([]byte, error) {
	_ = maxBytes
	t.mu.Lock()
	connected := t.connected
	rxCh := t.rxCh
	closed, end := t.closed, t.end
	t.mu.Unlock()
	if !connected || rxCh == nil {
		return nil, fmt.Errorf("%w: websocket receive", ErrNotConnected)
	}

	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case msg := <-rxCh:
		return msg, nil
	case <-timer.C:
		return []byte{}, nil
	case <-closed:
		_ = t.Disconnect(ctx)
		return nil, closedError("connection closed", end.close, nil)
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// IsConnected reports whether the connection is active.
func (t *WebSocketTransport) IsConnected() bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.connected && t.conn != nil
}

// Compile-time assertion that WebSocketTransport implements ConnectionTransport.
var _ ConnectionTransport = (*WebSocketTransport)(nil)
