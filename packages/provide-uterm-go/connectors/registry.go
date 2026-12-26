//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"fmt"
	"sort"
	"sync"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// Factory constructs a Connector from a session id, display name and connector
// config. It is the Go port of registry.SessionConnectorFactory.
type Factory func(sessionID, displayName string, config map[string]any) (Connector, error)

// wrap adapts a *transportConnector constructor into a Factory, converting a nil
// concrete pointer into a nil interface so a build error never yields a non-nil
// interface wrapping a nil pointer.
func wrap(fn func(string, string, map[string]any) (*transportConnector, error)) Factory {
	return func(sessionID, displayName string, config map[string]any) (Connector, error) {
		c, err := fn(sessionID, displayName, config)
		if err != nil {
			return nil, err
		}
		return c, nil
	}
}

// builtin holds the connector factories Build always accepts, keyed by
// connector_type. Order note: network connectors modern→legacy, then local —
// matching the Python _BUILTIN_CLASSES ordering. "pty" and "pty_capture" are
// last: Python registers them from the platform package rather than listing them
// as builtins, but PAM logins get sessions of these types.
var builtin = map[string]Factory{
	"websocket":   wrap(newWebSocket),
	"ssh":         wrap(newSSH),
	"telnet":      wrap(newTelnet),
	"shell":       newShell,
	"ushell":      newUshell,
	"pty":         wrap(newPTY),
	"pty_capture": buildCapture,
}

// buildCapture is newCapture as a Factory: the capture connector is its own
// type (it carries a scrollback and a restored screen), so wrap cannot adapt it.
func buildCapture(sessionID, displayName string, config map[string]any) (Connector, error) {
	c, err := newCapture(sessionID, displayName, config)
	if err != nil {
		return nil, err
	}
	return c, nil
}

var (
	registryMu sync.RWMutex
	registry   = map[string]Factory{}
)

// Register registers a custom connector factory under a type name (the Go port
// of register_connector), overriding any prior registration for that name.
func Register(name string, factory Factory) {
	registryMu.Lock()
	defer registryMu.Unlock()
	registry[name] = factory
}

// Build instantiates a connector by type name, preferring a custom-registered
// factory over the builtin one. Whatever it refuses, an unknown type or a config, it
// refuses for good, as build_connector does with a ValueError: a [transports.SettingsError].
func Build(sessionID, displayName, connectorType string, config map[string]any) (Connector, error) {
	registryMu.RLock()
	factory, ok := registry[connectorType]
	registryMu.RUnlock()
	if !ok {
		factory, ok = builtin[connectorType]
	}
	if !ok {
		return nil, &transports.SettingsError{Err: fmt.Errorf("unsupported connector_type: %s", screen.PyStrRepr(connectorType))}
	}
	conn, err := factory(sessionID, displayName, config)
	if err != nil {
		return nil, &transports.SettingsError{Err: err}
	}
	return conn, nil
}

// RegisteredTypes returns the sorted set of connector type names Build accepts
// (the builtins plus any custom registrations).
func RegisteredTypes() []string {
	seen := map[string]struct{}{}
	for name := range builtin {
		seen[name] = struct{}{}
	}
	registryMu.RLock()
	for name := range registry {
		seen[name] = struct{}{}
	}
	registryMu.RUnlock()
	out := make([]string, 0, len(seen))
	for name := range seen {
		out = append(out, name)
	}
	sort.Strings(out)
	return out
}
