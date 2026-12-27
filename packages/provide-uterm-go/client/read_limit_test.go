//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package client

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func checkControlRead(t *testing.T, opts *DialOptions, size int, accepted bool) {
	t.Helper()
	hub := newWSHub(t, func(ctx context.Context, c *websocket.Conn) {
		defer func() { _ = c.CloseNow() }()
		if c.Write(ctx, websocket.MessageText, make([]byte, size)) == nil {
			_, _, _ = c.Read(ctx)
		}
	})
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	c, err := Dial(ctx, hub.wsURL("/"), opts)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Close(websocket.StatusNormalClosure, "") }()
	frame, err := c.RecvFrame(ctx)
	if accepted {
		if err != nil || len(frame["data"].(string)) != size {
			t.Fatalf("wanted %d bytes, error %v", size, err)
		}
	} else if !errors.Is(err, websocket.ErrMessageTooBig) {
		t.Fatalf("accepted oversize control message: %v", err)
	}
}

func TestControlDefaultReadLimit(t *testing.T) {
	checkControlRead(t, nil, 1<<20, true)
	checkControlRead(t, nil, (1<<20)+1, false)
}

func TestControlMessageLimits(t *testing.T) {
	var corpus struct {
		Limits []struct {
			Bytes int
			Valid bool
		} `json:"message_limits"`
	}
	sharedcorpus.Read(t, "tunnelclient", &corpus)
	if len(corpus.Limits) < 5 {
		t.Fatal("missing message limit cases")
	}
	for _, row := range corpus.Limits {
		opts := &DialOptions{MaxMessageBytes: &row.Bytes}
		if row.Valid {
			checkControlRead(t, opts, min(row.Bytes, 1<<20+1), true)
		} else if _, err := Dial(t.Context(), "", opts); err == nil || !strings.Contains(err.Error(), "max_message_bytes") {
			t.Fatalf("limit %d: %v", row.Bytes, err)
		}
	}
	checkControlRead(t, &DialOptions{MaxMessageBytes: new(1)}, 2, false)
}
