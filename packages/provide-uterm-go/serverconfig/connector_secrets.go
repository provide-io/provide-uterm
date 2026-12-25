//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"fmt"
	"log/slog"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

const secretMask = "***"

// MaskedConnectorConfig returns a copy of config as viewers and logs may see
// it, every credential replaced by ***: replaced rather than removed, so a
// reader can still see that one was given. Port of
// connector_secrets.masked_connector_config.
func MaskedConnectorConfig(config map[string]any) map[string]any {
	masked := make(map[string]any, len(config))
	for key, value := range config {
		switch {
		case key == "password", key == "passphrase", key == "secret", key == "token",
			strings.HasPrefix(key, "client_key"):
			value = secretMask
		case key == "url":
			if raw, ok := value.(string); ok {
				value = transports.DisplayURL(raw)
			} else {
				value = secretMask
			}
		}
		masked[key] = value
	}
	return masked
}

// printable is d as it may be printed, without d's own formatting methods.
func (d SessionDefinition) printable() any {
	type plain SessionDefinition
	d.ConnectorConfig = MaskedConnectorConfig(d.ConnectorConfig)
	return plain(d)
}

// String prints the definition without the credentials its connector is given.
func (d SessionDefinition) String() string { return fmt.Sprintf("%+v", d.printable()) }

// GoString is String for %#v.
func (d SessionDefinition) GoString() string { return fmt.Sprintf("%#v", d.printable()) }

// LogValue is String for structured logs.
func (d SessionDefinition) LogValue() slog.Value { return slog.AnyValue(d.printable()) }
