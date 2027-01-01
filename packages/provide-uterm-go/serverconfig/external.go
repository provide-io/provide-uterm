//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"errors"
	"regexp"
)

var externalID = regexp.MustCompile("^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$")

// NormalizeExternal validates worker-owned sessions and enforces exclusive control.
// The hosted server has no program to spawn and never opens input on a worker's behalf.
func (s *SessionDefinition) NormalizeExternal() error {
	if s.ConnectorType != "external" {
		return nil
	}
	if !externalID.MatchString(s.SessionID) {
		return errors.New("invalid external session id")
	}
	if len(s.ConnectorConfig) != 0 {
		return errors.New("external sessions do not accept connector_config")
	}
	s.AutoStart = false
	s.InputMode = "hijack"
	return nil
}
