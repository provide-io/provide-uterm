//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"maps"
	"slices"
	"strings"
)

// The environment of a program that the server starts for a session. Port of
// provide.uterm.pty.environment.
//
// Whoever may type in the session can read all of it. The server's own holds
// signing keys, bearer tokens and API keys, so of it a program gets only what is
// named here. No rule may let a UTERM_* name through.
var (
	fromTheServer = nameSet(
		"PATH", "LANG", "TZ", "TMPDIR", "TMP", "TEMP", "TERM",
		// Windows: a program may not start, or not find its libraries, without.
		"SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "WINDIR", "APPDATA", "LOCALAPPDATA", "USERPROFILE",
	)
	ofTheUser = nameSet("HOME", "SHELL", "USER", "LOGNAME")
)

func nameSet(names ...string) map[string]bool {
	set := map[string]bool{}
	for _, name := range names {
		set[name] = true
	}
	return set
}

// Environment is what makes up the environment of a session's program besides the
// server's own; what comes later wins.
type Environment struct {
	PAM map[string]string
	// User is whom the program runs as; nil is the server's own user.
	User *ResolvedUser
	// Configured is the "env" of the session's connector_config.
	Configured map[string]string
	// CaptureSocket is what the program's keystrokes and output go to, and
	// CaptureLibrary what sends them there; "" is none.
	CaptureSocket, CaptureLibrary string
	// Darwin is that the program runs on macOS.
	Darwin bool
}

// Of returns the environment of a program that a server with the environment
// server ("NAME=value") starts, sorted by name.
func (e Environment) Of(server []string) []string {
	env := map[string]string{}
	user := map[string]string{}
	for _, entry := range server {
		name, value, _ := strings.Cut(entry, "=")
		switch {
		case fromTheServer[name] || strings.HasPrefix(name, "LC_"):
			env[name] = value
		case ofTheUser[name]:
			user[name] = value
		}
	}
	if e.User != nil {
		user = map[string]string{
			"HOME": e.User.Home, "SHELL": e.User.Shell, "USER": e.User.Name, "LOGNAME": e.User.Name,
		}
	}
	maps.Copy(env, e.PAM)
	maps.Copy(env, user)
	maps.Copy(env, e.Configured)
	if e.CaptureSocket != "" {
		env["UTERM_CAPTURE_SOCKET"] = e.CaptureSocket
		switch {
		case e.CaptureLibrary == "":
		case e.Darwin:
			env["DYLD_INSERT_LIBRARIES"], env["DYLD_FORCE_FLAT_NAMESPACE"] = e.CaptureLibrary, "1"
		default:
			env["LD_PRELOAD"] = e.CaptureLibrary
		}
	}
	entries := make([]string, 0, len(env))
	for name, value := range env {
		entries = append(entries, name+"="+value)
	}
	slices.Sort(entries)
	return entries
}
