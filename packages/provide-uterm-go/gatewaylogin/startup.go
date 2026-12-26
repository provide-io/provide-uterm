//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaylogin

import (
	"errors"
	"fmt"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/sqlite"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// ValidateStartup refuses a server that could not keep what it promises a gateway. A pass
// names the server it is for, so the server has to know its own address for certain; and a
// key that is forgotten at a restart is one that could be registered again by somebody
// else. Port of app.gateways._validate_gateways.
func ValidateStartup(cfg *serverconfig.UtermServerConfig) error {
	if len(cfg.Auth.Gateways) == 0 {
		return nil
	}
	if !cfg.Server.NamesPublicAddress() {
		return errors.New("auth.gateways needs server.public_base_url written out: a gateway's pass names the server " +
			"it is for (--host and --port replace the address by one that is made up)")
	}
	origin, err := gatewaypass.Audience(cfg.Server.PublicBaseURL)
	if err != nil {
		return fmt.Errorf("auth.gateways: server.public_base_url %w", err)
	}
	if !gatewaypass.IsSafeOrigin(origin) {
		return errors.New("auth.gateways needs server.public_base_url to be https, unless its host is loopback")
	}
	if serverconfig.IsLoopbackHost(cfg.Server.Host) || isOnDisk(&cfg.ControlPlane) {
		return nil
	}
	return errors.New("auth.gateways on a non-loopback bind needs control_plane.backend='sqlite' with a " +
		"control_plane.database_url on disk: registered keys must survive a restart")
}

func isOnDisk(plane *serverconfig.ControlPlaneConfig) bool {
	if plane.Backend != string(cp.BackendSQLite) || plane.DatabaseURL == nil {
		return false
	}
	path, err := sqlite.ResolveDatabasePath(*plane.DatabaseURL)
	return err == nil && path != ":memory:"
}
