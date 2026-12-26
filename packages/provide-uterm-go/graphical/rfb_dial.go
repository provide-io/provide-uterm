//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package graphical

import (
	"math"
	"strconv"
	"strings"
	"time"
)

const (
	// tlsScheme is the form of an endpoint that asks for TLS.
	tlsScheme = "rfbs://"
	// rfbConnectTimeout is how long a console may take to answer, and then to secure
	// the connection, unless its target says otherwise.
	rfbConnectTimeout = 5 * time.Second
)

// RfbDial is what a target says about how its console is dialled.
type RfbDial struct {
	Host string
	Port int
	// TLS is whether the connection is secured, and TLSInsecure whether by anybody.
	TLS, TLSInsecure bool
	ConnectTimeout   time.Duration
}

// CutTLSScheme is endpoint without the rfbs:// that asks for TLS, and whether it had it.
func CutTLSScheme(endpoint string) (string, bool) {
	return cutPrefixFold(strings.TrimSpace(endpoint), tlsScheme)
}

// RfbDialOf is how the console of an rfb target is dialled. TLS is asked for with tls or
// ssl in its config, and verified unless tls_insecure or ssl_insecure is set there. Port
// of dial_config_from_target.
func RfbDialOf(target *Definition) (RfbDial, error) {
	host, port, err := ParseRfbEndpoint(target.Endpoint)
	if err != nil {
		return RfbDial{}, err
	}
	config := target.Config
	return RfbDial{
		Host: host, Port: port,
		TLS:            isYes(config["tls"]) || isYes(config["ssl"]),
		TLSInsecure:    isYes(config["tls_insecure"]) || isYes(config["ssl_insecure"]),
		ConnectTimeout: connectTimeout(config["connect_timeout_s"]),
	}, nil
}

// isYes is a setting, as JSON or TOML decode it, as the yes or no it stands for. A word
// that is neither means no.
func isYes(value any) bool {
	switch v := value.(type) {
	case bool:
		return v
	case int64:
		return v != 0
	case float64:
		return v != 0
	case string:
		switch strings.ToLower(strings.TrimSpace(v)) {
		case "1", "true", "yes", "on":
			return true
		}
	}
	return false
}

// connectTimeout is a setting as a wait in seconds; one that is none is the default.
func connectTimeout(value any) time.Duration {
	seconds := 0.0
	switch v := value.(type) {
	case bool:
		if v {
			seconds = 1
		}
	case int64:
		seconds = float64(v)
	case float64:
		seconds = v
	case string:
		seconds, _ = strconv.ParseFloat(strings.TrimSpace(v), 64)
	}
	if !(seconds > 0) { // not a number either
		return rfbConnectTimeout
	}
	return time.Duration(math.Min(seconds, float64(math.MaxInt32)) * float64(time.Second))
}
