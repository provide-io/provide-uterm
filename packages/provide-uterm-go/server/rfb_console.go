//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"net"
	"net/http"
	"strconv"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
)

// rfbConn is the connection to an RFB console, plain or secured.
type rfbConn interface {
	net.Conn
	CloseWrite() error
}

// consoleRoots are the authorities that may vouch for an RFB console, nil for the
// machine's own; swappable in tests.
var consoleRoots *x509.CertPool

// dialRfbTarget connects to the console of an rfb target, for an attach as for a person:
// only to an address that the egress guard has seen, and secured if the target asks for
// that, never otherwise. Port of open_rfb_upstream and dial_checked.
func (s *Server) dialRfbTarget(ctx context.Context, target *graphical.Definition) (rfbConn, *consoleRefusal) {
	dial, err := graphical.RfbDialOf(target)
	if err != nil {
		return nil, &consoleRefusal{http.StatusForbidden, "invalid endpoint: " + err.Error()}
	}
	addresses, refused := s.checkedConsoleAddresses(ctx, target, dial.Host)
	if refused != nil {
		return nil, refused
	}
	endpoint := net.JoinHostPort(dial.Host, strconv.Itoa(dial.Port))
	conn, err := egress.DialFirst(ctx, dialConsole, "tcp", endpoint, addresses, dial.ConnectTimeout)
	if err == nil && !dial.TLS {
		return conn.(rfbConn), nil // it is of TCP
	}
	if err == nil {
		inTime, cancel := context.WithTimeout(ctx, dial.ConnectTimeout)
		defer cancel()
		secured := tls.Client(conn, &tls.Config{
			MinVersion: tls.VersionTLS12, ServerName: dial.Host, RootCAs: consoleRoots,
			InsecureSkipVerify: dial.TLSInsecure, //nolint:gosec // only where the target says so, for a lab with certificates of its own
		})
		if err = secured.HandshakeContext(inTime); err == nil {
			return secured, nil
		}
		_ = conn.Close()
	}
	// The error names the address, which the caller did not.
	s.logger.Info("gui_attach_rfb_failed", "target", target.TargetID, "tls", dial.TLS, "error", err.Error())
	return nil, &consoleRefusal{http.StatusBadGateway, attachRfbFailed}
}
