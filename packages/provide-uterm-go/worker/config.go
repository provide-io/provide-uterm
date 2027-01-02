//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package worker owns a program on a persistent terminal with an optional hub
// connection. Closing a local attachment or losing the hub leaves the program running.
package worker

import (
	"errors"
	"net"
	"net/url"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"
)

// Attachment is a duplex PTY stream. Resize and Write can run concurrently.
type Attachment interface {
	net.Conn
	Resize(cols, rows int) error
}

// Config is the startup configuration. An empty Server selects local-only operation.
// Argv is passed directly to the operating system, without shell expansion.
type Config struct {
	ID     string
	Socket string
	Argv   []string
	Server string
	Token  string
	// Foreground and Background are optional #RRGGBB values. Empty fields
	// leave the corresponding OSC colour queries unanswered.
	Foreground, Background string
	// Zero dimensions select the default 80 by 24 grid.
	Cols, Rows int
	Cwd        string
	Env        map[string]string
	// RemoteOutput transforms complete UTF-8 text chunks before they reach
	// either the hub stream or its snapshot. Local output remains unchanged.
	RemoteOutput func(string) string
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

var envName = regexp.MustCompile("^[A-Za-z_][A-Za-z0-9_]*$")

func (c Config) size() (int, int) {
	cols, rows := c.Cols, c.Rows
	if cols == 0 {
		cols = 80
	}
	if rows == 0 {
		rows = 24
	}
	return cols, rows
}

// ValidSize reports whether a terminal size is supported by all worker ports.
func ValidSize(cols, rows int) bool { return cols >= 1 && cols <= 512 && rows >= 1 && rows <= 256 }

var validColor = regexp.MustCompile("^#[0-9a-fA-F]{6}$")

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
	if c.Foreground != "" && !validColor.MatchString(c.Foreground) || c.Background != "" && !validColor.MatchString(c.Background) {
		return errors.New("worker: foreground and background must be #RRGGBB")
	}
	if !ValidSize(c.size()) {
		return errors.New("worker: invalid terminal size")
	}
	if c.Cwd != "" && (!filepath.IsAbs(c.Cwd) || strings.IndexByte(c.Cwd, 0) >= 0 || !utf8.ValidString(c.Cwd)) {
		return errors.New("worker: expected an absolute working directory")
	}
	for name, value := range c.Env {
		if !envName.MatchString(name) || strings.IndexByte(value, 0) >= 0 || !utf8.ValidString(value) {
			return errors.New("worker: invalid environment override")
		}
	}
	return checkPath(c.Socket)
}
