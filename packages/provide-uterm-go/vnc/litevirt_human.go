//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"context"
	"io"
	"log/slog"
	"net/http"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/grpc"
	"google.golang.org/grpc/metadata"

	pb "github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc/gen/litevirt/v1"
)

// wsReader adapts a WebSocket connection to an io.Reader
type wsReader struct {
	ctx  context.Context
	conn *websocket.Conn
	buf  []byte
}

func (r *wsReader) Read(p []byte) (n int, err error) {
	for len(r.buf) == 0 {
		_, msg, err := r.conn.Read(r.ctx)
		if err != nil {
			return 0, err
		}
		r.buf = msg
	}
	n = copy(p, r.buf)
	r.buf = r.buf[n:]
	return n, nil
}

// grpcWriter adapts the gRPC Send() stream to an io.Writer
type grpcWriter struct {
	stream grpc.BidiStreamingClient[pb.VNCData, pb.VNCData]
}

func (w *grpcWriter) Write(p []byte) (n int, err error) {
	if err := w.stream.Send(&pb.VNCData{Data: p}); err != nil {
		return 0, err
	}
	return len(p), nil
}

// showPictures passes what the console shows on to the viewer.
func showPictures(ctx context.Context, viewer *websocket.Conn, console grpc.BidiStreamingClient[pb.VNCData, pb.VNCData]) error {
	for {
		picture, err := console.Recv()
		if err != nil {
			return err
		}
		if err := viewer.Write(ctx, websocket.MessageBinary, picture.Data); err != nil {
			return err
		}
	}
}

// relayGrace is how long a relay that is over waits for its two ends.
const relayGrace = time.Second

// ServeHumanRelay proxies a WebSocket to litevirt ProxyVNC. policy is asked for each
// key, click and paste; what it refuses, or all of them if it is nil, is dropped. Once
// over is closed the session is no more, and the viewer is told so.
func ServeHumanRelay(w http.ResponseWriter, r *http.Request, over <-chan struct{}, cc grpc.ClientConnInterface, vmName string, policy PolicyEngine, sessionID, leaseID, principalID, principalRole string) {
	// Explicit origin policy: same-origin browsers only (nil OriginAllowed rejects
	// cross-origin upgrades in coder/websocket when Origin is set).
	c, err := websocket.Accept(w, r, &websocket.AcceptOptions{
		// Compression and origin defaults; InsecureSkipVerify is false.
		CompressionMode: websocket.CompressionDisabled,
	})
	if err != nil {
		slog.Error("websocket accept failed", "error", err)
		return
	}
	// Force close on exit to prevent leaks
	defer func() { _ = c.Close(websocket.StatusInternalError, "handler exited") }()
	c.SetReadLimit(1 << 20) // 1 MiB

	// The console's connection outlasts the viewer's, for what is let go of then.
	ctx, cancel := context.WithCancel(r.Context())
	defer cancel()
	viewing, stopViewing := context.WithCancel(ctx)
	defer stopViewing()

	client := pb.NewLiteVirtClient(cc)
	outCtx := metadata.AppendToOutgoingContext(ctx, "x-vm-name", vmName)

	stream, err := client.ProxyVNC(outCtx)
	if err != nil {
		slog.Error("proxyvnc dial failed", "error", err)
		_ = c.Close(websocket.StatusInternalError, "upstream unavailable")
		return
	}

	pictures, inputs, ended := make(chan error, 1), make(chan error, 1), make(chan struct{})
	go func() {
		defer close(ended)
		pictures <- showPictures(viewing, c, stream)
		for err := error(nil); err == nil; {
			_, err = stream.Recv()
		}
	}()
	input := &relayInput{dst: &grpcWriter{stream: stream}, mayInject: func() bool {
		select {
		case <-over:
			return false
		default:
		}
		return policy != nil && policy.CanInject(sessionID, leaseID, principalID, principalRole) == nil
	}}
	go func() { inputs <- input.run(&wsReader{ctx: viewing, conn: c}) }()

	// Once either pump is over, so is the other.
	select {
	case err = <-inputs:
		inputs <- nil
	case err = <-pictures:
	case <-over:
		// First the word of it, for that is lost with the connection.
		told := make(chan struct{})
		go func() {
			defer close(told)
			_ = c.Close(websocket.StatusNormalClosure, "session ended")
		}()
		select {
		case <-told:
		case <-time.After(relayGrace):
		}
	}
	stopViewing()
	late := time.After(relayGrace)
	select {
	case <-inputs:
		// What it was sent last is not to be lost: the console may finish drawing, to
		// nobody, and closes too.
		_ = stream.CloseSend()
		select {
		case <-ended:
		case <-late:
		}
	case <-late: // It hangs in a write: nothing more gets through.
	}
	cancel()
	if err != nil && err != io.EOF {
		slog.Error("human relay error", "error", err)
		_ = c.Close(websocket.StatusInternalError, "relay closed")
	} else {
		_ = c.Close(websocket.StatusNormalClosure, "eof")
	}
}
