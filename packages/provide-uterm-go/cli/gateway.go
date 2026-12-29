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
	"net"
	"os/signal"
	"path/filepath"
	"strconv"
	"syscall"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshgateway"
)

const plainGatewayID = "gateway"

// newGatewayCmd is `uterm gateway`, with `init` and `run`.
func newGatewayCmd() *cobra.Command {
	cmd := &cobra.Command{Use: "gateway", Short: "let people log in to a server with ssh", RunE: needsAction}
	cmd.AddCommand(&cobra.Command{
		Use:   "init DIR",
		Short: "make the gateway's two keys",
		Long:  "Make the key that signs the gateway's passes and its SSH host key. Never overwrites a file.",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			return runGatewayInit(args[0], cmd.OutOrStdout())
		},
	}, newGatewayRunCmd())
	return cmd
}

// needsAction is for a command that is only the name of others.
func needsAction(cmd *cobra.Command, args []string) error {
	if len(args) > 0 {
		return usageErrorf("unknown command %q for %q", args[0], cmd.CommandPath())
	}
	return usageErrorf("the following arguments are required: ACTION")
}

// runGatewayInit makes both keys, and says what the server and the clients have to know.
func runGatewayInit(directory string, out io.Writer) error {
	keys, err := sshgateway.CreateKeys(directory)
	var there *fs.PathError
	if errors.Is(err, fs.ErrExist) && errors.As(err, &there) {
		return fmt.Errorf("%s is there already, and stays as it is", there.Path)
	}
	if err != nil {
		return err
	}
	id := plainGatewayID
	if whole, err := filepath.Abs(directory); err == nil && gatewaypass.IsGatewayID(filepath.Base(whole)) {
		id = filepath.Base(whole)
	}
	_, err = fmt.Fprintf(out, `The keys are in %s. Keep them where nobody else can read them.

Lines for the configuration of the server:

[[auth.gateways]]
id = "%s"
public_key = """
%s"""

The fingerprint of the host key, for people who connect: %s
The same for a known_hosts, after the name of the host:
%s
`, directory, id, keys.PublicPEM(), keys.HostKeyFingerprint(), keys.HostKeyLine())
	return err
}

type gatewayOptions struct {
	Server, ID, Keys, CA, Bind string
	Port                       int
}

func newGatewayRunCmd() *cobra.Command {
	var opts gatewayOptions
	cmd := &cobra.Command{
		Use:   "run",
		Short: "serve SSH in front of a server",
		Long:  "Let people in whose key is registered at the server, and open their sessions.",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			return runGateway(cmd.Context(), &opts, cmd.OutOrStdout())
		},
	}
	f := cmd.Flags()
	f.StringVar(&opts.Server, "server", "", "the server; https, or http to this machine")
	f.StringVar(&opts.ID, "id", "", "the id of this gateway in the server's configuration")
	f.StringVar(&opts.Keys, "keys", "", "the directory made by 'init'")
	f.StringVar(&opts.CA, "ca", "", "the authority of the server's certificate, if private")
	f.StringVar(&opts.Bind, "bind", defaults.BindAll, "address to listen at")
	f.IntVar(&opts.Port, "port", defaults.GatewaySSHPort, "port to listen at")
	for _, name := range []string{"server", "id", "keys"} {
		_ = cmd.MarkFlagRequired(name)
	}
	return cmd
}

// runGateway serves SSH until SIGINT, SIGTERM or the end of ctx.
func runGateway(ctx context.Context, opts *gatewayOptions, out io.Writer) error {
	ctx, stop := signal.NotifyContext(ctx, syscall.SIGINT, syscall.SIGTERM)
	defer stop()
	keys, err := sshgateway.LoadKeys(opts.Keys)
	if err != nil {
		return err
	}
	server, err := sshgateway.NewServer(opts.Server, opts.ID, keys.Pass, opts.CA)
	if err != nil {
		return err
	}
	// The answer says nothing about any key: it is asked whether there is such a door.
	itself := sshgateway.Visitor{Fingerprint: keys.HostKeyFingerprint(), Address: defaults.ServerHost}
	if _, err := server.IsKnown(ctx, itself); errors.Is(err, sshgateway.ErrNoSSHLogin) {
		return fmt.Errorf("%s has no SSH login", server.URL())
	}
	listener, err := (&net.ListenConfig{}).Listen(ctx, "tcp", net.JoinHostPort(opts.Bind, strconv.Itoa(opts.Port)))
	if err != nil {
		return err
	}
	port := listener.Addr().(*net.TCPAddr).Port
	_, _ = fmt.Fprintf(out, "uterm gateway  ssh://%s  ->  %s\nhost key  %s\n",
		net.JoinHostPort(opts.Bind, strconv.Itoa(port)), server.URL(), keys.HostKeyFingerprint())
	return sshgateway.New(server, keys).Serve(ctx, listener)
}
