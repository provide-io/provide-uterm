//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/base64"
	"fmt"
	"net/http"
	"net/netip"
	"net/url"
	"os"
	"regexp"
	"sort"
	"strings"

	tea "github.com/charmbracelet/bubbletea"
	"github.com/coder/websocket"
	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// urlTunnelRe extracts a tunnel ID from an app/inspect/session/operator/s URL.
// Mirrors _URL_TUNNEL_RE.
var urlTunnelRe = regexp.MustCompile(`/(?:app/(?:inspect|session|operator)/|s/)([a-zA-Z0-9_-]+)`)

// newWatchCmd mirrors the Python `watch` subcommand (TUI HTTP traffic viewer).
func newWatchCmd() *cobra.Command {
	cmd := &cobra.Command{
		Use:          "watch TUNNEL",
		Short:        "TUI HTTP traffic viewer for tunnel sessions",
		Long:         "Connect to an existing tunnel and watch HTTP traffic in a terminal UI.",
		Args:         cobra.ExactArgs(1),
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, args []string) error {
			f := cmd.Flags()
			limit, _ := f.GetInt("max-message-bytes")
			if !wsalive.ValidMessageLimit(limit) {
				return usageErrorf("--max-message-bytes must be between 1 and %d", wsalive.MaxMessageBytesLimit)
			}
			server, _ := f.GetString("server")
			layout, _ := f.GetString("layout")
			token, _ := f.GetString("token")
			tokenFile, _ := f.GetString("token-file")
			if layout != "horizontal" && layout != "vertical" && layout != "modal" {
				return usageErrorf("--layout must be horizontal, vertical, or modal, got %q", layout)
			}
			return runWatch(cmd.Context(), args[0], server, layout, token, tokenFile, limit)
		},
	}
	f := cmd.Flags()
	f.StringP("server", "s", "", "tunnel server URL")
	f.Int("max-message-bytes", wsalive.DefaultMaxMessageBytes, "maximum incoming WebSocket message in bytes (1 to 16777216)")
	f.String("layout", "horizontal", "initial layout mode: horizontal, vertical, modal")
	f.String("token", "", "bearer token for auth")
	f.String("token-file", "", fmt.Sprintf("path to token file (default: %s, but not for a link to another machine without --server)", tokenFileDefault()))
	return cmd
}

// extractTunnelID extracts a tunnel ID from a bare ID or URL. Mirrors
// extract_tunnel_id.
func extractTunnelID(value string) string {
	if strings.Contains(value, "://") {
		base := strings.SplitN(value, "?", 2)[0]
		if m := urlTunnelRe.FindStringSubmatch(base); m != nil {
			return m[1]
		}
	}
	return value
}

// resolveWatchServer derives the server URL, falling back to the scheme+host of
// a URL-form tunnel argument (mirrors _cmd_watch).
func resolveWatchServer(tunnelArg, server string) (string, error) {
	if server == "" && strings.Contains(tunnelArg, "://") {
		if u, err := url.Parse(tunnelArg); err == nil {
			server = fmt.Sprintf("%s://%s", u.Scheme, u.Host)
		}
	}
	if server == "" {
		return "", usageErrorf("--server is required when passing a bare tunnel ID")
	}
	return server, nil
}

// watchWSURL builds the browser terminal WebSocket URL for a tunnel.
func watchWSURL(server, tunnelID string) string {
	base := strings.TrimRight(server, "/")
	base = strings.ReplaceAll(base, "http://", "ws://")
	base = strings.ReplaceAll(base, "https://", "wss://")
	return fmt.Sprintf("%s/ws/browser/%s/term", base, tunnelID)
}

// onThisMachine reports whether server leads to this machine, by the name or an
// address of its loopback. Port of _on_this_machine.
func onThisMachine(server string) bool {
	u, err := url.Parse(server)
	if err != nil {
		return false
	}
	if strings.EqualFold(u.Hostname(), "localhost") {
		return true
	}
	address, err := netip.ParseAddr(u.Hostname())
	return err == nil && (address == netip.IPv6Loopback() || address.Is4() && address.IsLoopback())
}

// watchToken is the token for the server that is watched, "" for none. A link may
// come from anybody. So the token of the default file is for a server that was
// named with --server, or on this machine; another server that a link leads to gets
// a token only if one was named. Port of _token_for.
func watchToken(tunnelArg, server, token, tokenFile string) string {
	if token != "" {
		return token
	}
	if tokenFile == "" {
		if server == "" && !onThisMachine(tunnelArg) {
			return ""
		}
		tokenFile = tokenFileDefault()
	}
	data, err := os.ReadFile(tokenFile)
	if err != nil {
		return ""
	}
	return strings.TrimSpace(string(data))
}

// watchDial is what `uterm watch` connects to, and the headers it brings.
func watchDial(tunnelArg, server, token, tokenFile string) (wsURL string, header http.Header, err error) {
	header = http.Header{}
	if tok := watchToken(tunnelArg, server, token, tokenFile); tok != "" {
		header.Set("Authorization", "Bearer "+tok)
	}
	server, err = resolveWatchServer(tunnelArg, server)
	return watchWSURL(server, extractTunnelID(tunnelArg)), header, err
}

// runWatch wires the WS reader to the bubbletea program.
func runWatch(ctx context.Context, tunnelArg, server, layout, token, tokenFile string, limit int) error {
	if ctx == nil {
		ctx = context.Background()
	}
	wsURL, header, err := watchDial(tunnelArg, server, token, tokenFile)
	if err != nil {
		return err
	}

	model := newWatchModel(extractTunnelID(tunnelArg), layout)
	program := tea.NewProgram(model, tea.WithContext(ctx), tea.WithAltScreen())
	go watchWSLoop(ctx, wsURL, header, program, limit)
	_, err = program.Run()
	return err
}

// watchWSLoop connects to the tunnel WebSocket and streams decoded HTTP frames
// into the running bubbletea program. It reports connection-state changes and
// retries are left to the operator (the process is interactive). It follows no
// redirect: the token is for the server that was asked.
func watchWSLoop(ctx context.Context, wsURL string, header http.Header, program *tea.Program, limit int) {
	conn, answer, err := websocket.Dial(ctx, wsURL, &websocket.DialOptions{
		HTTPHeader: header,
		HTTPClient: egress.NamedClient(nil),
	})
	if err != nil {
		var state connStateMsg
		if refused := tunnelclient.RefusedBy(answer); refused != nil {
			state.why = refused.Why
		}
		program.Send(state)
		return
	}
	conn.SetReadLimit(int64(limit))
	defer conn.CloseNow() //nolint:errcheck // best-effort close
	program.Send(connStateMsg{connected: true})
	frames := newHTTPFrames()
	for {
		typ, msg, rerr := wsalive.Read(ctx, conn)
		if rerr != nil {
			program.Send(connStateMsg{why: whyEnded(rerr)})
			return
		}
		if typ != websocket.MessageText {
			continue
		}
		for _, frame := range frames.read(string(msg)) {
			program.Send(httpFrameMsg(frame))
		}
	}
}

// decodeBody renders a request/response body for the detail view. Port of
// _decode_body.
func decodeBody(b64 string, truncated, binary bool, size int) string {
	if b64 != "" {
		data, err := base64.StdEncoding.DecodeString(b64)
		if err != nil {
			return "(decode error)"
		}
		return string(data)
	}
	if truncated {
		return fmt.Sprintf("(truncated, %s)", humanSize(size))
	}
	if binary {
		return fmt.Sprintf("(binary, %s)", humanSize(size))
	}
	return ""
}

// sortedKeys returns map keys in deterministic order. Deviation from the Textual
// app, which iterates headers in insertion order; Go maps are unordered, so the
// detail view sorts for stable rendering (and golden tests).
func sortedKeys(m map[string]string) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}
