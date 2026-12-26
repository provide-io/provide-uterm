//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gateway

import (
	"context"
	"strconv"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// A gateway forwards a complete upstream message, or none of it.
func TestGatewayReceiveLimits(t *testing.T) {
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
		t.Run(strconv.Itoa(row.Bytes), func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			written := make(chan error, 1)
			root := startScriptedWS(t, map[string]func(context.Context, *websocket.Conn){
				"/": func(_ context.Context, c *websocket.Conn) {
					defer func() { _ = c.CloseNow() }()
					if _, _, err := c.Read(ctx); err != nil {
						written <- err
						return
					}
					written <- c.Write(ctx, websocket.MessageBinary, make([]byte, row.Bytes))
					_ = c.Close(websocket.StatusNormalClosure, "done")
				},
			})
			cfg := basePumpConfig(&controlState{})
			got := 0
			cfg.writeClient = func(data []byte) error { got += len(data); return nil }
			if _, err := pumpOnce(ctx, root+"/", cfg); err != nil {
				t.Fatal(err)
			}
			select {
			case err := <-written:
				if err != nil {
					t.Fatal(err)
				}
			case <-ctx.Done():
				t.Fatal(ctx.Err())
			}
			want := 0
			if row.Accepted {
				want = row.Bytes
			}
			if got != want {
				t.Fatalf("forwarded %d bytes, want %d", got, want)
			}
		})
	}
}
