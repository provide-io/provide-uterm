//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"crypto/ecdsa"
	"fmt"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

const maxSSHKeyMaxIdleDays = 365

// GatewayConfig is one gateway: its name, and the key that proves a pass to be its own.
// Port of config_schema_gateway.GatewayConfig. What it needs of the rest of the
// configuration is checked at start.
type GatewayConfig struct {
	ID         string `json:"id" toml:"id" required:"yes"`
	PublicKey  string `json:"public_key" toml:"public_key" required:"yes"`
	AllowAdmin bool   `json:"allow_admin" toml:"allow_admin"`
}

// validateGateways refuses a gateway whose name or key cannot be used, and two with one
// name or with one key: a pass would not say which made it. No error quotes a key.
func validateGateways(a *AuthConfig) error {
	if days := a.SSHKeyMaxIdleDays; days < 1 || days > maxSSHKeyMaxIdleDays {
		return fmt.Errorf("auth.ssh_key_max_idle_days must be 1 to %d, got: %d", maxSSHKeyMaxIdleDays, days)
	}
	keys := make([]*ecdsa.PublicKey, len(a.Gateways))
	for i, gateway := range a.Gateways {
		if !gatewaypass.IsGatewayID(gateway.ID) {
			shown := []rune(gateway.ID)
			return fmt.Errorf("auth.gateways: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; got: %s",
				screen.PyStrRepr(string(shown[:min(len(shown), 80)])))
		}
		key, err := gatewaypass.LoadKey(gateway.PublicKey)
		if err != nil {
			return fmt.Errorf("auth.gateways: public_key of '%s' %w", gateway.ID, err)
		}
		keys[i] = key
	}
	for i, gateway := range a.Gateways {
		for j, other := range a.Gateways[:i] {
			if other.ID == gateway.ID {
				return fmt.Errorf("auth.gateways: the id '%s' is there twice", gateway.ID)
			}
			// The keys and not the texts: PEM can be written in many ways.
			if keys[j].Equal(keys[i]) {
				return fmt.Errorf("auth.gateways: '%s' and '%s' have the same public_key", other.ID, gateway.ID)
			}
		}
	}
	return nil
}
