//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package worker owns a program on a persistent terminal with an optional hub
// connection. Closing a local attachment or losing the hub leaves the program running.
package worker

import (
	"errors"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"
)

// Config is the startup configuration. An empty Server selects local-only operation.
// Argv is passed directly to the operating system, without shell expansion.
type Config struct {
	ID     string
	Socket string
	Argv   []string
	Server string
	Token  string
}

var serverOrigin = regexp.MustCompile("^((http|ws)s?)://")

func validServer(addr string) bool {
	u, err := url.Parse(addr)
	if err != nil || u.Hostname() == "" || u.User != nil || !serverOrigin.MatchString(addr) || strings.ContainsAny(addr, "?# \\") {
		return false
	}
	if u.Port() == "" {
		return true
	}
	port, err := strconv.ParseUint(u.Port(), 10, 16)
	return err == nil && port != 0
}

var validID = regexp.MustCompile("^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}$")

// Validate checks the arguments and socket directory before starting any process.
func (c Config) Validate() error {
	if !validID.MatchString(c.ID) {
		return errors.New("worker: invalid ID")
	}
	if len(c.Argv) == 0 || len(c.Argv) > 4096 || c.Argv[0] == "" {
		return errors.New("worker: expected a program and at most 4096 arguments including its name")
	}
	for _, arg := range c.Argv {
		if len(arg) >= 131072 || !utf8.ValidString(arg) || strings.IndexByte(arg, 0) >= 0 {
			return errors.New("worker: invalid program argument")
		}
	}
	if c.Server != "" && !validServer(c.Server) {
		return errors.New("worker: expected HTTP(S) or WS(S) without credentials, query or fragment")
	}
	if c.Token != "" && (c.Server == "" || len(c.Token) > 8192 || strings.IndexFunc(c.Token, func(r rune) bool { return r <= 32 || r >= 127 }) >= 0) {
		return errors.New("worker: invalid token or missing server")
	}
	return checkPath(c.Socket)
}
