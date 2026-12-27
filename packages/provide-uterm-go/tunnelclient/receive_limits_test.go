//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package tunnelclient

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestTunnelReceiveLimits(t *testing.T) {
	var corpus struct {
		Limits []struct {
			Bytes    int
			Accepted bool
		} `json:"receive_limits"`
	}
	sharedcorpus.Read(t, "tunnelclient", &corpus)
	if len(corpus.Limits) < 2 {
		t.Fatal("missing receive limits")
	}
	for _, row := range corpus.Limits {
		for _, kind := range []websocket.MessageType{websocket.MessageBinary, websocket.MessageText} {
			t.Run(fmt.Sprintf("%s/%d", kind, row.Bytes), func(t *testing.T) {
				ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
				defer cancel()
				// The wire size includes the channel and flags.
				frame := EncodeFrame(ChannelData, make([]byte, row.Bytes-2), FlagData)
				wsURL := wsServer(t, func(_ context.Context, c *websocket.Conn, _ string) {
					if c.Write(ctx, kind, frame) == nil {
						_, _, _ = c.Read(ctx)
					}
				})
				client := NewClient(wsURL, "")
				if kind == websocket.MessageText {
					client = NewGuardedClient(wsURL, "", nil)
				}
				if err := client.Connect(ctx); err != nil {
					t.Fatal(err)
				}
				defer func() { _ = client.Close() }()
				text, data, err := client.RecvMessage(ctx)
				if !row.Accepted {
					if !errors.Is(err, websocket.ErrMessageTooBig) {
						t.Fatalf("oversize message, got %d bytes and error %v", len(data), err)
					}
					return
				}
				if err != nil || text != (kind == websocket.MessageText) || !bytes.Equal(data, frame) {
					t.Fatalf("text=%t, bytes=%d, error=%v", text, len(data), err)
				}
			})
		}
	}
}
