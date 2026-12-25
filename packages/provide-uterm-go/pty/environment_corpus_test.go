//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"encoding/json"
	"os"
	"reflect"
	"strings"
	"testing"
)

// TestEnvironmentCorpus replays ptyconnector § environments: what the program of a
// session knows of the server's environment.
func TestEnvironmentCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/ptyconnector_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Environments []struct {
			Name                           string
			Server, PAM, Configured, Child map[string]string
			User                           *struct{ Home, Shell, Name string }
			CaptureSocket                  string `json:"capture_socket"`
			CaptureLibrary                 string `json:"capture_library"`
			Platform                       string
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Environments) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Environments), err)
	}
	entries := func(env map[string]string) []string {
		out := []string{}
		for name, value := range env {
			out = append(out, name+"="+value)
		}
		return out
	}
	for _, row := range corpus.Environments {
		around := Environment{
			PAM: row.PAM, Configured: row.Configured, CaptureSocket: row.CaptureSocket,
			CaptureLibrary: row.CaptureLibrary, Darwin: row.Platform == "darwin",
		}
		if row.User != nil {
			around.User = &ResolvedUser{Home: row.User.Home, Shell: row.User.Shell, Name: row.User.Name}
		}
		got := map[string]string{}
		for _, entry := range around.Of(entries(row.Server)) {
			name, value, _ := strings.Cut(entry, "=")
			got[name] = value
		}
		if !reflect.DeepEqual(got, row.Child) {
			t.Errorf("%s:\n got %v\nwant %v", row.Name, got, row.Child)
		}
	}
}

// What a program that a session starts is told of the server's own environment.
func TestTheProgramKnowsNoneOfTheServersSecrets(t *testing.T) {
	t.Setenv("UTERM_WORKER_BEARER_TOKEN", "the-servers-own")
	t.Setenv("LC_ALL", "C")
	c := makeConn(t, "/bin/sh", []string{"-c", "env; echo done"}, map[string]any{"env": map[string]any{"MINE": "yes"}})
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Stop(t.Context()) }()
	knows := waitForScreen(t, c, "done")
	if strings.Contains(knows, "UTERM_") || !strings.Contains(knows, "LC_ALL=C") || !strings.Contains(knows, "MINE=yes") {
		t.Errorf("it knows\n%s", knows)
	}
}
