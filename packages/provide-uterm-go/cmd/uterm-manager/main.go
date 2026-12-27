//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Command uterm-manager runs a standalone swarm manager (the Go port of the
// provide-uterm External Management Tier), without game plugins. It mirrors the
// Python manager/cli.py entry point plus create_manager_app + AgentManager.run.
package main

import (
	"context"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"sync"
	"syscall"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/manager"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/webserver"
)

// parseArgs applies the simple --host/--port/--log-level flags onto cfg,
// mirroring manager/cli.py's hand-rolled arg loop.
func parseArgs(cfg *manager.ManagerConfig, args []string) {
	for i := 0; i < len(args); i++ {
		switch {
		case args[i] == "--host" && i+1 < len(args):
			cfg.Host = args[i+1]
			i++
		case args[i] == "--port" && i+1 < len(args):
			if p, err := strconv.Atoi(args[i+1]); err == nil {
				cfg.Port = p
			}
			i++
		case args[i] == "--log-level" && i+1 < len(args):
			cfg.LogLevel = args[i+1]
			i++
		}
	}
}

func main() {
	cfg := manager.DefaultManagerConfig()
	parseArgs(&cfg, os.Args[1:])

	if err := run(cfg); err != nil {
		diagnostics.GetLogger(context.Background(), "provide.uterm.manager").Error("swarm_manager_failed")
		os.Exit(1)
	}
}

// run builds the app, starts the background loops, and serves HTTP until a signal (or
// auto-shutdown) ends it, mirroring AgentManager.run. The workers end with it, and the
// fleet is written down for the next start.
func run(cfg manager.ManagerConfig) error {
	logger := diagnostics.GetLogger(context.Background(), "provide.uterm.manager")
	s, handler, err := manager.CreateManagerApp(cfg, manager.AppOptions{})
	if err != nil {
		return err
	}
	ln, err := net.Listen("tcp", net.JoinHostPort(cfg.Host, strconv.Itoa(cfg.Port)))
	if err != nil {
		return err // the state on disk is that of whoever listens there
	}
	signalled, forget := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer forget()
	ctx, end := context.WithCancel(signalled)
	defer end()
	s.M.Shutdown = end

	background, stop := context.WithCancel(context.Background())
	var loops sync.WaitGroup
	s.M.StartBackground(background, &loops)

	logger.Info("swarm_manager_starting", "port", cfg.Port)
	err = webserver.Serve(ctx, &http.Server{Handler: handler, ReadHeaderTimeout: readHeaderTimeout}, ln)
	logger.Info("swarm_manager_stopping")
	stop()
	loops.Wait()
	s.M.Close(err == nil)
	return err
}

// readHeaderTimeout is how long a client may take to send its headers.
const readHeaderTimeout = 30 * time.Second
