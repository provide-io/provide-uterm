//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os/signal"
	"strconv"
	"sync"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/webserver"
)

// inspectOptions carries the resolved `uterm inspect` arguments.
type inspectOptions struct {
	Server                 string
	Port                   int
	ListenPort             int
	Token                  string
	TokenFile              string
	DisplayName            string
	Intercept              bool
	InterceptTimeout       float64
	InterceptTimeoutAction string
}

// newInspectCmd wires the `inspect` subcommand (HTTP reverse proxy with traffic
// inspection), mirroring the Python flags/help one-for-one.
func newInspectCmd() *cobra.Command {
	cmd := &cobra.Command{
		Use:          "inspect PORT",
		Short:        "HTTP reverse proxy with traffic inspection via tunnel server",
		Long:         "Forward HTTP traffic to a local port through a remote tunnel server with structured inspection.",
		Args:         cobra.ExactArgs(1),
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, args []string) error {
			port, err := strconv.Atoi(args[0])
			if err != nil {
				return usageErrorf("PORT must be an integer: %q", args[0])
			}
			f := cmd.Flags()
			opts := inspectOptions{Port: port}
			opts.Server, _ = f.GetString("server")
			opts.ListenPort, _ = f.GetInt("listen-port")
			opts.Token, _ = f.GetString("token")
			opts.TokenFile, _ = f.GetString("token-file")
			opts.DisplayName, _ = f.GetString("display-name")
			opts.Intercept, _ = f.GetBool("intercept")
			opts.InterceptTimeout, _ = f.GetFloat64("intercept-timeout")
			opts.InterceptTimeoutAction, _ = f.GetString("intercept-timeout-action")
			if opts.InterceptTimeoutAction != "forward" && opts.InterceptTimeoutAction != "drop" {
				return usageErrorf("--intercept-timeout-action must be forward or drop, got %q", opts.InterceptTimeoutAction)
			}
			return runInspect(cmd.Context(), opts, cmd.OutOrStdout(), cmd.ErrOrStderr())
		},
	}
	f := cmd.Flags()
	f.StringP("server", "s", "", "CF worker / tunnel server URL")
	f.Int("listen-port", 0, "local proxy listen port (0 = auto-assign, default: 0)")
	f.String("token", "", "bearer token for API auth")
	f.String("token-file", tokenFileDefault(), "path to token file")
	f.String("display-name", "", "override display name (default: http:<port>)")
	f.Bool("intercept", false, "enable HTTP request interception (pause before forwarding)")
	f.Float64("intercept-timeout", 30.0, "seconds to wait for browser action (default: 30)")
	f.String("intercept-timeout-action", "forward", "action on timeout: forward (default) or drop")
	_ = cmd.MarkFlagRequired("server")
	return cmd
}

// runInspect registers an HTTP tunnel, opens the inspection channel, starts the
// action receiver, and serves the reverse proxy until SIGINT/SIGTERM.
func runInspect(ctx context.Context, opts inspectOptions, out, errw io.Writer) error {
	if ctx == nil {
		ctx = context.Background()
	}
	displayName := opts.DisplayName
	if displayName == "" {
		displayName = fmt.Sprintf("http:%d", opts.Port)
	}
	token := readTunnelToken(opts.Token, opts.TokenFile)

	_, _ = fmt.Fprint(out, "Creating tunnel... ")
	info, err := createTunnel(ctx, opts.Server, map[string]any{
		"tunnel_type":  "http",
		"display_name": displayName,
		"local_port":   opts.Port,
	}, token, "uterm-inspect/1.0")
	if err != nil {
		_, _ = fmt.Fprintln(out)
		return err
	}
	if tid := info.resolvedTunnelID(); tid != "" {
		_, _ = fmt.Fprintf(out, "done (%s)\n", tid)
	} else {
		_, _ = fmt.Fprintln(out, "done")
	}
	if info.WSEndpoint == "" {
		return fmt.Errorf("server response missing ws_endpoint")
	}
	wsEndpoint := resolveWSEndpoint(opts.Server, info.WSEndpoint)

	_, _ = fmt.Fprintf(out, "Inspecting HTTP traffic on localhost:%d\n", opts.Port)
	if info.ShareURL != "" {
		_, _ = fmt.Fprintf(out, "  Share: %s\n", info.ShareURL)
		sayHowLong(out, info)
	}
	if opts.Intercept {
		_, _ = fmt.Fprintf(out, "  Intercept: ON (timeout: %gs, action: %s)\n",
			opts.InterceptTimeout, opts.InterceptTimeoutAction)
	}
	_, _ = fmt.Fprintln(out, "Press Ctrl+C to stop.")

	sigCtx, stop := signal.NotifyContext(ctx, syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	client := tunnelclient.NewClient(wsEndpoint, info.WorkerTok)
	if err := client.Connect(sigCtx); err != nil {
		return notOpened(err)
	}
	defer func() { _ = client.Close() }()
	if err := openTunnelChannel(sigCtx, client, tunnelclient.OpenHTTPFrame(opts.Port)); err != nil {
		return fmt.Errorf("cannot open http channel: %w", err)
	}

	gate := tunnelclient.NewInterceptGate(opts.InterceptTimeout, opts.InterceptTimeoutAction)
	gate.SetEnabled(opts.Intercept)

	sess := &inspectSession{client: client, gate: gate, targetPort: opts.Port, errw: errw}
	sess.broadcastState(sigCtx)

	ln, err := net.Listen("tcp", net.JoinHostPort("127.0.0.1", strconv.Itoa(opts.ListenPort)))
	if err != nil {
		return err
	}
	return sess.serve(sigCtx, ln)
}

// openTunnelChannel sends the frame that opens a tunnel's data channel right
// after Connect. A package variable only so a test can fail it: on a socket
// that has just connected, the write cannot be made to fail from outside.
// Production always sends through the client.
var openTunnelChannel = func(ctx context.Context, c *tunnelclient.Client, frame []byte) error {
	return c.SendRaw(ctx, frame)
}

// inspectSession holds the mutable state shared between the reverse-proxy
// handler and the ws action receiver for one `uterm inspect` run.
type inspectSession struct {
	client     *tunnelclient.Client
	gate       *tunnelclient.InterceptGate
	targetPort int
	errw       io.Writer

	mu         sync.Mutex
	reqCounter int
}

// nextRID returns the next request id ("r1", "r2", ...), matching inspect.py.
func (s *inspectSession) nextRID() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.reqCounter++
	return "r" + strconv.Itoa(s.reqCounter)
}

// sendHTTP frames a JSON object on ChannelHTTP.
func (s *inspectSession) sendHTTP(ctx context.Context, obj map[string]any) {
	payload, err := json.Marshal(obj)
	if err != nil {
		return
	}
	s.send(ctx, payload, tunnelclient.ChannelHTTP)
}

// send is best-effort, like Python's suppressed sends. What it sends is sent to its end,
// also when whoever made the request that it is about has given up: half of it would end
// the tunnel.
func (s *inspectSession) send(ctx context.Context, payload []byte, channel byte) {
	_ = s.client.SendData(context.WithoutCancel(ctx), payload, channel)
}

// broadcastState emits the current intercept state on ChannelHTTP.
func (s *inspectSession) broadcastState(ctx context.Context) {
	s.sendHTTP(ctx, map[string]any{
		"type":            "http_intercept_state",
		"enabled":         s.gate.Enabled(),
		"inspect_enabled": s.gate.InspectEnabled(),
		"timeout_s":       s.gate.TimeoutS(),
		"timeout_action":  s.gate.TimeoutAction(),
	})
}

// serve starts the action receiver and runs the reverse-proxy HTTP server on ln until ctx
// is cancelled, or the server ends the tunnel, which is an error: whoever looks at the
// traffic is there no more, and this is for them. When ctx is cancelled, the requests that
// are open have lastWordTimeout to be told of, and then the tunnel is closed: a server that
// takes nothing would hold them up. Exposed for tests binding :0.
func (s *inspectSession) serve(ctx context.Context, ln net.Listener) error {
	watched, end := context.WithCancel(ctx)
	defer end()
	tunnelEnded := make(chan error, 1)
	go func() {
		defer end()
		tunnelEnded <- s.receiveActions(context.WithoutCancel(ctx))
	}()
	defer context.AfterFunc(ctx, func() {
		s.gate.CancelAll("forward")
		time.Sleep(lastWordTimeout)
		_ = s.client.Close()
	})()
	server := &http.Server{Handler: http.HandlerFunc(s.handle), ReadHeaderTimeout: 30 * time.Second}
	if err := webserver.Serve(watched, server, ln); err != nil || ctx.Err() != nil {
		return err
	}
	return endedByServer(<-tunnelEnded)
}
