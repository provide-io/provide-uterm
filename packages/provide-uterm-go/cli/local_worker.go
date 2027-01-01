//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"errors"
	"io"
	"os"
	"os/signal"
	"strings"
	"syscall"

	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/worker"
)

func newWorkerCmd() *cobra.Command {
	var cfg worker.Config
	var tokenFile string
	cmd := &cobra.Command{
		Use:   "worker [flags] -- CMD...",
		Short: "run a persistent terminal worker",
		RunE: func(cmd *cobra.Command, args []string) error {
			if cmd.ArgsLenAtDash() != 0 || len(args) == 0 {
				return usageErrorf("worker needs -- CMD [ARGS...]")
			}
			cfg.Argv = args
			if cmd.Flags().Changed("server") && cfg.Server == "" {
				return usageErrorf("expected a server URL")
			}
			if cmd.Flags().Changed("token-file") {
				if cfg.Server == "" || tokenFile == "" {
					return usageErrorf("--token-file requires a file and --server")
				}
				token, err := readWorkerToken(tokenFile)
				if err != nil {
					return err
				}
				cfg.Token = token
			}
			if err := cfg.Validate(); err != nil {
				return &usageError{err}
			}
			ctx, stop := signal.NotifyContext(cmd.Context(), os.Interrupt, syscall.SIGTERM)
			defer stop()
			return worker.Run(ctx, cfg)
		},
	}
	f := cmd.Flags()
	f.StringVar(&cfg.ID, "id", "", "worker session ID")
	f.StringVar(&cfg.Socket, "socket", "", "private local Unix socket path")
	f.StringVar(&cfg.Server, "server", "", "optional hub URL")
	f.StringVar(&tokenFile, "token-file", "", "file containing the worker bearer token")
	_ = cmd.MarkFlagRequired("id")
	_ = cmd.MarkFlagRequired("socket")
	return cmd
}

func readWorkerToken(path string) (string, error) {
	f, err := openWorkerToken(path)
	if err != nil {
		return "", err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		return "", errors.New("worker: expected a regular token file")
	}
	data, err := io.ReadAll(io.LimitReader(f, 8195))
	token := string(data)
	if line, ok := strings.CutSuffix(token, "\n"); ok {
		token = strings.TrimSuffix(line, "\r")
	}
	if err != nil || len(data) > 8194 || token == "" || len(token) > 8192 || strings.IndexFunc(token, func(ch rune) bool { return ch < 33 || ch > 126 }) >= 0 {
		return "", errors.New("worker: expected 1–8192 printable token characters without spaces")
	}
	return token, nil
}

func newAttachCmd() *cobra.Command {
	var path string
	cmd := &cobra.Command{
		Use:   "attach",
		Short: "attach to a local terminal worker",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx, stop := signal.NotifyContext(cmd.Context(), os.Interrupt, syscall.SIGTERM)
			defer stop()
			c, err := worker.Attach(ctx, path)
			if err != nil {
				return err
			}
			defer func() { _ = c.Close() }()
			return attachTerminal(ctx, c, cmd.InOrStdin(), cmd.OutOrStdout(), cmd.ErrOrStderr())
		},
	}
	cmd.Flags().StringVar(&path, "socket", "", "private local Unix socket path")
	_ = cmd.MarkFlagRequired("socket")
	return cmd
}
