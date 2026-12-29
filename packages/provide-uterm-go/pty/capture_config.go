//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"errors"
	"fmt"
	"math"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
)

// captureConfig is a capture connector's connector_config, read.
type captureConfig struct {
	socketPath, stdinSocketPath string
	socketMode, cols, rows      int
	connectTimeout              float64
}

// parseCaptureConfig reads config whole or says why no connector can use it.
// The size and the timeout it leaves out are defaults'.
func parseCaptureConfig(config map[string]any, defaults captureConfig) (captureConfig, error) {
	refused := func(err error) (captureConfig, error) { return captureConfig{}, err }
	if err := checkUnknownKeys("CaptureConnector", config, captureConnectorKeys); err != nil {
		return refused(err)
	}
	if _, ok := config["socket_path"]; !ok {
		return refused(errors.New("CaptureConnector requires 'socket_path' in connector_config"))
	}
	set := defaults
	set.socketPath = fmt.Sprintf("%v", config["socket_path"])
	set.stdinSocketPath, _ = optString(config, "stdin_socket_path")
	var err error
	for _, size := range []struct {
		key  string
		into *int
	}{{"cols", &set.cols}, {"rows", &set.rows}} {
		if value, given := config[size.key]; given {
			if *size.into, err = pyInt(value); err != nil {
				return refused(err)
			}
		}
	}
	if value, given := config["connect_timeout_s"]; given {
		if set.connectTimeout, err = pyFloat(value); err != nil {
			return refused(err)
		}
	}
	// The permissions the socket is bound with. The server sets it from
	// pam.capture_socket_mode on every capture session, over anything the
	// stored config says.
	set.socketMode = OwnerOnlySocketMode
	if value, given := config["socket_mode"]; given {
		if set.socketMode, err = CheckSocketMode(value); err != nil {
			return refused(err)
		}
	}
	return set, nil
}

// Reconfigure applies a new, whole configuration to the running connector and
// reports whether it could. Whoever creates a capture session (PAM) knows only
// the socket the shim writes to; the keystroke socket and the terminal size
// arrive later, from whoever owns the session. Those apply in place. A
// different capture socket, or mode of it, takes a new bind, and is left for a
// restart. A config no connector can use is an error, and changes nothing. Port
// of CaptureConnector.reconfigure.
func (c *CaptureConnector) Reconfigure(config map[string]any) (applied bool, err error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	set, err := parseCaptureConfig(config, captureConfig{cols: c.cols, rows: c.rows, connectTimeout: c.connectTimeout})
	if err != nil {
		return false, err
	}
	if set.socketPath != c.socketPath || set.socketMode != c.socketMode {
		return false, nil
	}
	// Compared with what the last config said: the path in use may be an announced
	// one, which a config that never named a path keeps.
	if set.stdinSocketPath != c.configStdinSocketPath {
		// A path named here wins over any the producer announces, and one that
		// is cleared lets it announce one again.
		c.configStdinSocketPath = set.stdinSocketPath
		c.setStdinPathLocked(set.stdinSocketPath)
	}
	if set.cols != c.configCols || set.rows != c.configRows {
		c.configCols, c.configRows = set.cols, set.rows
		c.repaint = c.repaint || set.cols != c.cols || set.rows != c.rows
		c.cols, c.rows = set.cols, set.rows
	}
	return true, nil
}

// pyInt is the reference's int() of a decoded JSON or TOML value.
func pyInt(value any) (int, error) {
	switch v := value.(type) {
	case int:
		return v, nil
	case int64:
		return int(v), nil
	case bool:
		if v {
			return 1, nil
		}
		return 0, nil
	case float64:
		switch {
		case math.IsNaN(v):
			return 0, errors.New("cannot convert float NaN to integer")
		case math.IsInf(v, 0):
			return 0, errors.New("cannot convert float infinity to integer")
		case math.Abs(v) > math.MaxInt32:
			return 0, fmt.Errorf("too large an integer: %v", v)
		}
		return int(v), nil
	case string:
		number, err := pynumber.Int(v)
		if err != nil {
			return 0, fmt.Errorf("invalid literal for int() with base 10: '%s'", v)
		}
		return number, nil
	}
	return 0, fmt.Errorf("int() argument must be a string, a bytes-like object or a real number, not '%s'", pyTypeName(value))
}

// pyFloat is the reference's float() of a decoded JSON or TOML value.
func pyFloat(value any) (float64, error) {
	switch v := value.(type) {
	case float64:
		return v, nil
	case int, int64, bool:
		whole, err := pyInt(v)
		return float64(whole), err
	case string:
		number, err := strconv.ParseFloat(strings.TrimSpace(v), 64)
		if err != nil {
			return 0, fmt.Errorf("could not convert string to float: '%s'", v)
		}
		return number, nil
	}
	return 0, fmt.Errorf("float() argument must be a string or a real number, not '%s'", pyTypeName(value))
}

// pyTypeName is the reference's name for the type of a value that is no number.
func pyTypeName(value any) string {
	switch value.(type) {
	case nil:
		return "NoneType"
	case map[string]any:
		return "dict"
	default:
		return "list"
	}
}
