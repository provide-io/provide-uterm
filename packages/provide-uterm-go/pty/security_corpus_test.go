//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"encoding/json"
	"os"
	"os/user"
	"strconv"
	"strings"
	"testing"
)

type platformUser struct {
	UID, GID int
	Name     string
}

type platformCorpus struct {
	Passwd map[string]platformUser
	UIDMap []struct {
		Name      string
		Arguments map[string]any
		AllowRoot bool `json:"allow_root"`
		Error     *string
		User      *platformUser
	} `json:"uid_map"`
	Spawn []struct {
		Name   string
		Config map[string]any
		Error  *string
		User   *platformUser
	} `json:"pty_spawn"`
}

// loadPlatformCorpus reads security_platform_golden.json, recorded from the
// reference by packages/provide-uterm-ts/testdata/gen_security_platform_golden.py,
// and points account lookups at the accounts it was recorded against.
func loadPlatformCorpus(t *testing.T) platformCorpus {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_platform_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus platformCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Passwd) == 0 || len(corpus.UIDMap) == 0 || len(corpus.Spawn) == 0 {
		t.Fatal("empty corpus")
	}
	byName, byID := lookupUser, lookupUserID
	t.Cleanup(func() { lookupUser, lookupUserID = byName, byID })
	account := func(name string) *user.User {
		entry := corpus.Passwd[name]
		return &user.User{Username: name, Uid: strconv.Itoa(entry.UID), Gid: strconv.Itoa(entry.GID), HomeDir: "/home/" + name}
	}
	lookupUser = func(name string) (*user.User, error) {
		if _, ok := corpus.Passwd[name]; !ok {
			return nil, user.UnknownUserError(name)
		}
		return account(name), nil
	}
	lookupUserID = func(uid string) (*user.User, error) {
		for name, entry := range corpus.Passwd {
			if strconv.Itoa(entry.UID) == uid {
				return account(name), nil
			}
		}
		return nil, user.UnknownUserError(uid)
	}
	return corpus
}

func checkIdentity(t *testing.T, name string, got *ResolvedUser, err error, want *platformUser, wantErr *string) {
	t.Helper()
	if wantErr != nil {
		if err == nil {
			t.Errorf("%s: %+v, want %q", name, got, *wantErr)
		} else if text := strings.ReplaceAll(err.Error(), `"`, `'`); text != *wantErr {
			t.Errorf("%s: %q, want %q", name, text, *wantErr)
		}
		return
	}
	switch {
	case err != nil:
		t.Errorf("%s: %v", name, err)
	case want == nil && got != nil, want != nil && (got == nil || got.UID != want.UID || got.GID != want.GID || got.Name != want.Name):
		t.Errorf("%s: %+v, want %+v", name, got, want)
	}
}

func TestUIDMapCorpus(t *testing.T) {
	for _, row := range loadPlatformCorpus(t).UIDMap {
		config := map[string]any{"command": "/bin/sh"}
		for key, value := range row.Arguments {
			config[key] = value
		}
		c, err := NewPTYConnector("s", "S", config)
		if uid := row.Arguments["run_as_uid"]; uid == true || uid == "1000" {
			// This port checks the type as the connector is built.
			assertErr(t, err, "run_as_uid must be an integer")
			continue
		}
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		c.uidMap = NewUidMap(nil, row.AllowRoot)
		got, err := c.resolveUser()
		checkIdentity(t, row.Name, got, err, row.User, row.Error)
	}
}

func TestPTYSpawnIdentityCorpus(t *testing.T) {
	for _, row := range loadPlatformCorpus(t).Spawn {
		config := map[string]any{"command": "/bin/sh"}
		for key, value := range row.Config {
			config[key] = value
		}
		c, err := NewPTYConnector("s", "S", config)
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		got, err := c.resolveUser()
		checkIdentity(t, row.Name, got, err, row.User, row.Error)
	}
}
