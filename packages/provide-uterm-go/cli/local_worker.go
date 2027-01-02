//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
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
	var env []string
	cmd := &cobra.Command{
		Use:   "worker [flags] -- CMD...",
		Short: "run a persistent terminal worker",
		RunE: func(cmd *cobra.Command, args []string) error {
			if cmd.ArgsLenAtDash() != 0 || len(args) == 0 {
				return usageErrorf("worker needs -- CMD [ARGS...]")
			}
			cfg.Argv = args
			if cmd.Flags().Changed("foreground") && cfg.Foreground == "" || cmd.Flags().Changed("background") && cfg.Background == "" {
				return usageErrorf("expected a colour in #RRGGBB form")
			}
			if !worker.ValidSize(cfg.Cols, cfg.Rows) || cmd.Flags().Changed("cwd") && cfg.Cwd == "" {
				return usageErrorf("expected a valid terminal size and working directory")
			}
			cfg.Env = make(map[string]string, len(env))
			for _, pair := range env {
				name, value, found := strings.Cut(pair, "=")
				if _, dup := cfg.Env[name]; dup || !found {
					return usageErrorf("expected distinct --env NAME=value entries")
				}
				cfg.Env[name] = value
			}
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
	f.IntVar(&cfg.Cols, "cols", 80, "initial terminal columns")
	f.IntVar(&cfg.Rows, "rows", 24, "initial terminal rows")
	f.StringVar(&cfg.Foreground, "foreground", "", "answer terminal foreground queries with #RRGGBB")
	f.StringVar(&cfg.Background, "background", "", "answer terminal background queries with #RRGGBB")
	f.StringVar(&cfg.Cwd, "cwd", "", "absolute working directory")
	f.StringArrayVar(&env, "env", nil, "child environment override NAME=value (repeatable)")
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

func sizeAttachment(c worker.Attachment, in io.Reader, cols, rows int) error {
	if cols != 0 {
		return c.Resize(cols, rows)
	}
	return initialSize(c, in)
}

func newAttachCmd() *cobra.Command {
	var path string
	var cols, rows int
	cmd := &cobra.Command{
		Use:   "attach",
		Short: "attach to a local terminal worker",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx, stop := signal.NotifyContext(cmd.Context(), os.Interrupt, syscall.SIGTERM)
			defer stop()
			if (cmd.Flags().Changed("cols") || cmd.Flags().Changed("rows")) && !worker.ValidSize(cols, rows) {
				return usageErrorf("supply valid --cols and --rows together")
			}
			c, err := worker.Attach(ctx, path)
			if err != nil {
				return err
			}
			defer func() { _ = c.Close() }()
			return runAttachment(ctx, cmd, c, cols, rows)
		},
	}
	cmd.Flags().IntVar(&cols, "cols", 0, "terminal columns")
	cmd.Flags().IntVar(&rows, "rows", 0, "terminal rows")
	cmd.Flags().StringVar(&path, "socket", "", "private local Unix socket path")
	_ = cmd.MarkFlagRequired("socket")
	return cmd
}

func runAttachment(ctx context.Context, cmd *cobra.Command, c worker.Attachment, cols, rows int) error {
	if err := sizeAttachment(c, cmd.InOrStdin(), cols, rows); err != nil {
		return err
	}
	return attachTerminal(ctx, c, cmd.InOrStdin(), cmd.OutOrStdout(), cmd.ErrOrStderr())
}
