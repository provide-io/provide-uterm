//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"errors"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// ushellConnectTimeout is what the addresses of one host share to answer in. The
// shell itself limits how long a whole request may take.
const ushellConnectTimeout = 10 * time.Second

// errUshellAddress is what the terminal says of every address that is refused.
var errUshellAddress = errors.New("the address is internal or cannot be found (security.ushell_block_private_addresses)")

// UshellWeb is what makes the requests of a ushell, for [shell.ConnectorConfig],
// and nil when the shell goes wherever it is told. With
// security.ushell_block_private_addresses on, each request, that of a redirect
// too, passes the guard of the webhooks with loopback refused: it goes to the
// addresses that were checked, or through the guard's proxy. Port of
// ushell_web.ushell_send; conformance/EGRESS_GUARD.md §8.
func UshellWeb(security serverconfig.SecurityConfig, guard *EgressGuard) http.RoundTripper {
	if !security.UshellBlockPrivateAddresses {
		return nil
	}
	return &publicWeb{guard: guard, transport: guard.Client(ushellConnectTimeout).Transport}
}

type publicWeb struct {
	guard     *EgressGuard
	transport http.RoundTripper
}

func (w *publicWeb) RoundTrip(req *http.Request) (*http.Response, error) {
	route, _, err := w.guard.CheckWebhookDestination(req.Context(), req.URL.String(), false)
	if err != nil {
		return nil, errUshellAddress
	}
	req = egress.Via(req, route)
	req.Header.Set("Accept-Encoding", "identity")
	return w.transport.RoundTrip(req)
}
