//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package webserver ends an HTTP server the way every one of ours ends.
package webserver

import (
	"context"
	"net"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
)

// ShutdownLimit is how long a server that ends waits for the requests that are open.
const ShutdownLimit = defaults.ShutdownLimitS * time.Second

// Serve serves on ln until ctx ends, and then ends server as [Shutdown] does. It returns
// an error when the server stops by itself.
func Serve(ctx context.Context, server *http.Server, ln net.Listener) error {
	stopped := make(chan error, 1)
	go func() { stopped <- server.Serve(ln) }()
	select {
	case <-ctx.Done():
		Shutdown(server, ShutdownLimit)
		return nil
	case err := <-stopped:
		// Never http.ErrServerClosed: only the other arm ends the server.
		return err
	}
}

// Shutdown lets the requests that are open finish for as long as limit, and then ends
// them. A request that never ends would keep the program alive otherwise.
func Shutdown(server *http.Server, limit time.Duration) {
	ctx, cancel := context.WithTimeout(context.Background(), limit)
	defer cancel()
	if server.Shutdown(ctx) != nil {
		_ = server.Close()
	}
}
