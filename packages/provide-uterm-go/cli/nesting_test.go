//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// What a browser or a server sends to a command line nests no deeper than it may.
func TestWhatACommandIsSentNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		pad := `"pad":` + nesting(depth-1) + `}`
		action := []byte(`{"type":"http_action","id":"r1","action":"forward",` + pad)
		for isText, data := range map[bool][]byte{true: action, false: tunnelclient.EncodeFrame(tunnelclient.ChannelHTTP, action, 0)} {
			if _, ok := decodeActionMessage(isText, data); ok != may {
				t.Errorf("an action %d deep, as text %v: %v", depth, isText, ok)
			}
		}
		shown := `{"_channel":"http",` + pad
		if got := newHTTPFrames().read(fmt.Sprintf("\x10\x02%08x:%s", len(shown), shown)); len(got) != 0 {
			t.Errorf("a frame %d deep: %v", depth, got) // it is a control frame, which nests less
		}
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(`{"tunnel_id":"t1",` + pad))
		}))
		if _, err := createTunnel(context.Background(), server.URL, nil, "", ""); (err == nil) != may {
			t.Errorf("a tunnel %d deep: %v", depth, err)
		}
		server.Close()
	}
}
