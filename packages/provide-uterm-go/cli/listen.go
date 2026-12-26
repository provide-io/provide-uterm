//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os/signal"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/colors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gateway"
)

// listenOptions carries the resolved `uterm listen` arguments.
type listenOptions struct {
	WSURL                string
	Bind                 string
	Port                 int
	ColorMode            string
	TextEncoding         string
	IacNegotiate         bool
	AllowUnauthenticated bool
}

// newListenCmd mirrors the Python `listen` subcommand: telnet clients → a WebSocket
// server. Over SSH the one way in is `uterm gateway`.
func newListenCmd() *cobra.Command {
	cmd := &cobra.Command{
		Use:          "listen WS_URL",
		Short:        "telnet client → remote WS server (start a TCP listener)",
		Long:         "Accept traditional telnet clients and proxy them to a remote WebSocket terminal server.",
		Args:         cobra.ExactArgs(1),
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, args []string) error {
			f := cmd.Flags()
			opts := listenOptions{WSURL: args[0]}
			opts.Port, _ = f.GetInt("port")
			opts.Bind, _ = f.GetString("bind")
			opts.ColorMode, _ = f.GetString("color-mode")
			opts.TextEncoding, _ = f.GetString("text-encoding")
			noIac, _ := f.GetBool("no-iac-negotiate")
			opts.IacNegotiate = !noIac
			opts.AllowUnauthenticated, _ = f.GetBool("allow-unauthenticated-telnet")
			return runListen(cmd.Context(), opts, cmd.OutOrStdout())
		},
	}
	f := cmd.Flags()
	f.IntP("port", "p", defaults.GatewayTelnetPort,
		fmt.Sprintf("telnet TCP listen port (default: %d)", defaults.GatewayTelnetPort))
	f.String("bind", defaults.BindAll, fmt.Sprintf("bind address (default: %s)", defaults.BindAll))
	f.String("color-mode", "passthrough", "ANSI color downgrade mode: passthrough, 256, 16")
	f.String("text-encoding", gateway.Latin1,
		"what upstream WebSocket TEXT frames become for the telnet client: latin-1 for an upstream whose "+
			"characters 0-255 are bytes, cp437 for one that sends real text")
	f.Bool("no-iac-negotiate", false, "Disable RFC 1091 TTYPE / RFC 1572 NEW-ENVIRON negotiation on the telnet listener.")
	f.Bool("allow-unauthenticated-telnet", false, "Explicitly allow the plaintext telnet listener on a non-loopback bind address.")
	return cmd
}

// runListen serves telnet clients until SIGINT/SIGTERM or the end of ctx.
func runListen(ctx context.Context, opts listenOptions, out io.Writer) error {
	if opts.Port == 0 {
		return errors.New("--port must be non-zero")
	}
	mode := colors.ColorMode(opts.ColorMode)
	if mode != colors.ModePassthrough && mode != colors.Mode256 && mode != colors.Mode16 {
		return fmt.Errorf("--color-mode must be passthrough, 256, or 16, got %q", opts.ColorMode)
	}
	if opts.TextEncoding != gateway.Latin1 && opts.TextEncoding != gateway.CP437 {
		return fmt.Errorf("--text-encoding must be latin-1 or cp437, got %q", opts.TextEncoding)
	}
	sigCtx, stop := signal.NotifyContext(ctx, syscall.SIGINT, syscall.SIGTERM)
	defer stop()
	gw := &gateway.TelnetWsGateway{
		WSURL:                opts.WSURL,
		ColorMode:            mode,
		TextEncoding:         opts.TextEncoding,
		IacNegotiate:         opts.IacNegotiate,
		IacNegotiateTimeout:  400 * time.Millisecond,
		AllowUnauthenticated: opts.AllowUnauthenticated,
		ReconnectDelay:       3 * time.Second,
		MaxReconnects:        12,
	}
	ln, err := gw.Start(opts.Bind, opts.Port)
	if err != nil {
		return err
	}
	_, _ = fmt.Fprintf(out, "uterm listen  telnet://%s:%d  ->  %s\n", opts.Bind, opts.Port, egress.DisplayURL(opts.WSURL))
	return gw.Serve(sigCtx, ln)
}
