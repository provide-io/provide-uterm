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
	"fmt"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	ptel "github.com/provide-io/provide-telemetry/go"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/manager"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/webserver"
)

// parseArgs applies the simple --host/--port/--log-level flags onto cfg,
// mirroring manager/cli.py's hand-rolled arg loop.
func parseArgs(cfg *manager.ManagerConfig, args []string) (explicit bool, err error) {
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
		case args[i] == "--log-level":
			if i+1 >= len(args) {
				return false, fmt.Errorf("--log-level requires a value")
			}
			i++
			level := strings.ToUpper(strings.TrimSpace(args[i]))
			switch level {
			case "TRACE", "DEBUG", "INFO", "WARN", "ERROR", "CRITICAL":
			case "WARNING":
				level = "WARN"
			case "FATAL":
				level = "CRITICAL"
			default:
				return false, fmt.Errorf("invalid --log-level")
			}
			cfg.LogLevel = level
			explicit = true
		}
	}
	return explicit, nil
}

func main() {
	if err := standalone(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func standalone(args []string) error {
	if len(args) == 1 && (args[0] == "--help" || args[0] == "-h") {
		fmt.Println("Usage: uterm-manager [--host HOST] [--port PORT] [--log-level LEVEL]")
		fmt.Println("Manager diagnostics: trace, debug, info, warn, error, critical (aliases warning, fatal)")
		return nil
	}
	cfg := manager.DefaultManagerConfig()
	explicit, err := parseArgs(&cfg, args)
	if err != nil {
		return err
	}
	if explicit {
		settings, err := ptel.ConfigFromEnv()
		if err != nil {
			return fmt.Errorf("invalid telemetry configuration")
		}
		settings.Logging.ModuleLevels["provide.uterm.manager"] = cfg.LogLevel
		if _, err = ptel.SetupTelemetry(ptel.WithConfig(settings)); err != nil {
			return fmt.Errorf("unable to configure telemetry")
		}
		defer func() {
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			defer cancel()
			_ = ptel.ShutdownTelemetry(ctx)
		}()
	}
	if err := run(cfg); err != nil {
		diagnostics.GetLogger(context.Background(), "provide.uterm.manager").Error("swarm_manager_failed")
		return fmt.Errorf("manager failed to start or serve")
	}
	return nil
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

	logger.Info("swarm_manager_starting")
	if cfg.Port == 0 {
		if _, err := fmt.Fprintln(os.Stdout, "uterm-manager port", ln.Addr().(*net.TCPAddr).Port); err != nil {
			_ = ln.Close()
			s.M.Close(false)
			return err
		}
	}

	background, stop := context.WithCancel(context.Background())
	var loops sync.WaitGroup
	s.M.StartBackground(background, &loops)

	err = webserver.Serve(ctx, &http.Server{Handler: handler, ReadHeaderTimeout: readHeaderTimeout}, ln)
	logger.Info("swarm_manager_stopping")
	stop()
	loops.Wait()
	s.M.Close(err == nil)
	return err
}

// readHeaderTimeout is how long a client may take to send its headers.
const readHeaderTimeout = 30 * time.Second
