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
	"io/fs"
	"os"
	"os/exec"
	"os/signal"
	"os/user"
	"strings"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// shareOptions carries the resolved `uterm share` arguments.
type shareOptions struct {
	Server      string
	Cmd         []string
	Token       string
	TokenFile   string
	Attach      bool
	DisplayName string
}

// newShareCmd wires the `share` subcommand (PTY → tunnel WS → shareable URL),
// mirroring the Python flags/help one-for-one.
func newShareCmd() *cobra.Command {
	cmd := &cobra.Command{
		Use:          "share [CMD ...]",
		Short:        "share a terminal session via tunnel server",
		Long:         "Spawn a PTY (or attach to current TTY) and share via a remote tunnel.",
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, args []string) error {
			f := cmd.Flags()
			opts := shareOptions{Cmd: args}
			opts.Server, _ = f.GetString("server")
			opts.Token, _ = f.GetString("token")
			opts.TokenFile, _ = f.GetString("token-file")
			opts.Attach, _ = f.GetBool("attach")
			opts.DisplayName, _ = f.GetString("display-name")
			return runShare(cmd.Context(), opts, cmd.OutOrStdout())
		},
	}
	f := cmd.Flags()
	f.StringP("server", "s", "", "CF worker / tunnel server URL")
	f.String("token", "", "bearer token for API auth")
	f.String("token-file", tokenFileDefault(), fmt.Sprintf("path to token file (default: %s)", tokenFileDefault()))
	f.Bool("attach", false, "attach to current TTY instead of spawning a new PTY")
	f.String("display-name", "", "override display name (default: user@hostname)")
	_ = cmd.MarkFlagRequired("server")
	return cmd
}

// osHostname is os.Hostname, as a package variable only so a test can make it
// fail; it does not fail on a working host.
var osHostname = os.Hostname

// shareDisplayName builds the display name from --display-name or user@hostname.
func shareDisplayName(override string) string {
	if override != "" {
		return override
	}
	name := "unknown"
	if u, err := user.Current(); err == nil && u.Username != "" {
		name = u.Username
	}
	host, err := osHostname()
	if err != nil || host == "" {
		host = "localhost"
	}
	return name + "@" + host
}

// runShare registers a terminal tunnel, prints the shareable URLs, spawns a PTY
// (or attaches to the current TTY), and bridges it to the tunnel until the child
// exits or SIGINT/SIGTERM fires.
func runShare(ctx context.Context, opts shareOptions, out io.Writer) error {
	if ctx == nil {
		ctx = context.Background()
	}
	token := readTunnelToken(opts.Token, opts.TokenFile)
	info, err := createTunnel(ctx, opts.Server, map[string]any{
		"tunnel_type":  "terminal",
		"display_name": shareDisplayName(opts.DisplayName),
	}, token, "uterm-share/1.0")
	if err != nil {
		return err
	}
	if info.WSEndpoint == "" {
		return fmt.Errorf("server response missing ws_endpoint")
	}
	wsEndpoint := resolveWSEndpoint(opts.Server, info.WSEndpoint)

	_, _ = fmt.Fprintln(out, "Sharing terminal session...")
	_, _ = fmt.Fprintf(out, "  View:    %s\n", info.ShareURL)
	_, _ = fmt.Fprintf(out, "  Control: %s\n", info.ControlURL)
	sayHowLong(out, info)
	_, _ = fmt.Fprintln(out)
	_, _ = fmt.Fprintln(out, "Connected. Press Ctrl+C to stop sharing.")

	src, err := openShareSource(opts)
	if err != nil {
		return err
	}
	defer func() { _ = src.Close() }()

	sigCtx, stop := signal.NotifyContext(ctx, syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	client := tunnelclient.NewClient(wsEndpoint, info.WorkerTok)
	if err := client.Connect(sigCtx); err != nil {
		return notOpened(err)
	}
	defer func() { _ = client.Close() }()

	if err := bridgeShare(sigCtx, client, src); err != nil {
		return endedByServer(err)
	}
	return nil
}

// openShareSource returns a TtyProxy in --attach mode, else a freshly spawned
// PTY child running the requested command (or $SHELL).
func openShareSource(opts shareOptions) (tunnelclient.PTYSource, error) {
	if opts.Attach {
		p := tunnelclient.NewTtyProxy()
		if _, _, err := p.Start(); err != nil {
			return nil, fmt.Errorf("cannot enter raw mode: %w", err)
		}
		return p, nil
	}
	src, err := tunnelclient.SpawnPTY(opts.Cmd)
	if err != nil {
		return nil, cannotStart(err)
	}
	return src, nil
}

// cannotStart says which program err is about, and why it did not start, as the
// reference does.
func cannotStart(err error) error {
	program, reason := "the program", err.Error()
	if unknown := (*exec.Error)(nil); errors.As(err, &unknown) {
		program, err = unknown.Name, syscall.ENOENT
	}
	if refused := (*fs.PathError)(nil); errors.As(err, &refused) {
		program = refused.Path
	}
	if errno := syscall.Errno(0); errors.As(err, &errno) {
		reason = errno.Error()
		reason = strings.ToUpper(reason[:1]) + reason[1:]
	}
	return fmt.Errorf("cannot start %s: %s", program, reason)
}

// bridgeShare pumps bytes both ways between the PTY source and the tunnel until either
// side ends, or ctx does. It returns the error that ended the tunnel, if that is what
// it was, and otherwise tells the far end that it is over. Both ways are framed: of what
// the server sends, only the payload of a frame on ChannelData is for the terminal. A
// message for another channel, or one too short for a header, is passed over. When ctx ends,
// the program is asked to end too, and what it says until then is sent. It waits for nobody
// longer than lastWordTimeout: a program may say nothing, or take nothing, and so may the
// server. Closing the source ends the program and what is left here.
func bridgeShare(ctx context.Context, client *tunnelclient.Client, src tunnelclient.PTYSource) error {
	// To give up a read or a write in the middle would end the connection without a word.
	// The caller closes it.
	uncut := context.WithoutCancel(ctx)
	programEnded := make(chan struct{})
	tunnelEnded := make(chan error, 1)
	typed := make(chan []byte)

	// PTY → WS
	go func() {
		buf := make([]byte, 4096)
		for {
			n, rerr := src.Read(buf)
			if n > 0 && client.SendData(uncut, buf[:n], tunnelclient.ChannelData) != nil {
				return // the reading of the tunnel says why it has ended
			}
			if rerr != nil {
				close(programEnded)
				return
			}
		}
	}()

	// WS → PTY
	go func() {
		defer close(typed)
		tunnelEnded <- client.RecvInto(uncut, typed)
	}()
	go func() {
		for message := range typed {
			frame, err := tunnelclient.DecodeFrame(message)
			if err != nil || frame.Channel != tunnelclient.ChannelData || len(frame.Payload) == 0 {
				continue
			}
			// A program that has ended takes nothing more, but its last output may still
			// be on its way out: the reading of that says when it is over.
			_, _ = src.Write(frame.Payload)
		}
	}()

	select {
	case err := <-tunnelEnded:
		return err
	case <-programEnded:
	case <-ctx.Done():
	}
	last, cancel := context.WithTimeout(uncut, lastWordTimeout)
	defer cancel()
	if ctx.Err() != nil && src.HangUp() {
		select {
		case <-programEnded:
		case <-last.Done():
		}
	}
	_ = client.SendEOF(last, tunnelclient.ChannelData)
	return nil
}

// lastWordTimeout is how long a program that is stopped has for its last output, and how
// long it may take to tell the far end that a share is over.
const lastWordTimeout = time.Second
