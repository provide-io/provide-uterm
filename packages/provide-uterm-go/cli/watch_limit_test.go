//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func checkWatchRead(t *testing.T, limit, size int, accepted bool) {
	t.Helper()
	frame := makeChannelFrame(map[string]any{"_channel": "http", "type": "http_req", "id": "r1", "method": "GET", "url": "/"})
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		c, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer func() { _ = c.CloseNow() }()
		msg := strings.Repeat(" ", size-len(frame)) + frame
		if c.Write(ctx, websocket.MessageText, []byte(msg)) == nil {
			_ = c.Close(websocket.StatusNormalClosure, "done")
		}
	}))
	defer srv.Close()
	p, models := runWatchProgram(t, "horizontal")
	watchWSLoop(ctx, "ws"+strings.TrimPrefix(srv.URL, "http"), http.Header{}, p, limit)
	p.Quit()
	select {
	case model := <-models:
		if got := len(model.(watchModel).exchanges); (got == 1) != accepted {
			t.Fatalf("watch received %d exchanges for %d bytes", got, size)
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
}

func TestWatchReadLimit(t *testing.T) {
	checkWatchRead(t, 1<<20, 1<<20, true)
	checkWatchRead(t, 1<<20, (1<<20)+1, false)
}

func TestWatchMessageLimits(t *testing.T) {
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
		cmd := newWatchCmd()
		cmd.SilenceErrors = true
		cmd.SetArgs([]string{"--max-message-bytes", strconv.Itoa(row.Bytes), "bare"})
		err := cmd.ExecuteContext(t.Context())
		want := "--max-message-bytes"
		if row.Valid {
			want = "--server is required"
		}
		if err == nil || !strings.Contains(err.Error(), want) {
			t.Fatalf("limit %d: %v", row.Bytes, err)
		}
	}
	checkWatchRead(t, 128, 128, true)
	checkWatchRead(t, 128, 129, false)
}
