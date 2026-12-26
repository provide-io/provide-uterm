//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Which server `uterm watch` sends which token to. A link may come from anybody, so
// the token of the default file goes to this machine or to a server that was named.
func TestWatchBringsTheDefaultTokenOnlyWhereItMay(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	byDefault := tokenFileDefault()
	other := filepath.Join(t.TempDir(), "other")
	if err := os.MkdirAll(filepath.Dir(byDefault), 0o700); err != nil {
		t.Fatal(err)
	}
	for path, token := range map[string]string{byDefault: "from-default\n", other: " from-other\n"} {
		if err := os.WriteFile(path, []byte(token), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	const link = "https://warp.example/s/t1"
	for _, tc := range []struct {
		argv        []string
		host, token string
	}{
		{[]string{link}, "warp.example", ""},
		{[]string{link, "--token-file", ""}, "warp.example", ""},
		{[]string{link, "--server", ""}, "warp.example", ""},
		{[]string{"http://10.0.0.1:8080/s/t1"}, "10.0.0.1", ""},
		{[]string{"http://0.0.0.0:8080/s/t1"}, "0.0.0.0", ""},
		{[]string{"http://[::2]:8080/s/t1"}, "::2", ""},
		{[]string{"http://[::ffff:7f00:1]:8080/s/t1"}, "::ffff:7f00:1", ""},
		{[]string{"https://localhost.warp.example/s/t1"}, "localhost.warp.example", ""},
		{[]string{"https://notlocalhost/s/t1"}, "notlocalhost", ""},
		{[]string{"https://127.0.0.1.warp.example/s/t1"}, "127.0.0.1.warp.example", ""},
		{[]string{"https://localhost@warp.example/s/t1"}, "warp.example", ""},
		{[]string{"https://localhost:80@warp.example/s/t1"}, "warp.example", ""},
		{[]string{"https://warp.example/s/t1?host=localhost"}, "warp.example", ""},
		{[]string{"http://localhost:8080/s/t1"}, "localhost", "from-default"},
		{[]string{"http://LOCALHOST:8080/s/t1"}, "LOCALHOST", "from-default"},
		{[]string{"http://127.0.0.1:8080/s/t1"}, "127.0.0.1", "from-default"},
		{[]string{"http://127.8.9.10:8080/s/t1"}, "127.8.9.10", "from-default"},
		{[]string{"http://[::1]:8080/s/t1"}, "::1", "from-default"},
		{[]string{link, "--token", "typed"}, "warp.example", "typed"},
		{[]string{link, "--token", "typed", "--token-file", other}, "warp.example", "typed"},
		{[]string{link, "--token-file", other}, "warp.example", "from-other"},
		{[]string{link, "--token-file", byDefault}, "warp.example", "from-default"},
		{[]string{link, "--token-file", other + ".none"}, "warp.example", ""},
		{[]string{link, "--server", "https://mine.example"}, "mine.example", "from-default"},
		{[]string{"t1", "--server", "https://mine.example"}, "mine.example", "from-default"},
	} {
		cmd := newWatchCmd()
		if err := cmd.ParseFlags(tc.argv); err != nil {
			t.Fatal(err)
		}
		flag := func(name string) string { return cmd.Flag(name).Value.String() }
		wsURL, header, err := watchDial(cmd.Flags().Arg(0), flag("server"), flag("token"), flag("token-file"))
		if err != nil {
			t.Fatalf("%v: %v", tc.argv, err)
		}
		asked, err := url.Parse(wsURL)
		if err != nil {
			t.Fatal(err)
		}
		if got := strings.TrimPrefix(header.Get("Authorization"), "Bearer "); asked.Hostname() != tc.host || got != tc.token {
			t.Errorf("%v: %q to %s, want %q to %s", tc.argv, got, asked.Hostname(), tc.token, tc.host)
		}
	}
	if onThisMachine("http://[::1/s/t1") {
		t.Error("a link that cannot be read leads to this machine")
	}
}

func TestWatchAsksOnceWhereverItIsSent(t *testing.T) {
	for _, status := range []int{301, 302, 303, 307, 308, 403} {
		var asked []string
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			asked = append(asked, r.URL.Path+" "+r.Header.Get("Authorization"))
			w.Header().Set("Location", "/elsewhere")
			w.WriteHeader(status)
		}))
		program, ended := runWatchProgram(t, "horizontal")
		header := http.Header{"Authorization": {"Bearer typed"}}
		watchWSLoop(context.Background(), strings.Replace(server.URL, "http", "ws", 1)+"/first", header, program)
		program.Quit()
		<-ended
		server.Close()
		if !slices.Equal(asked, []string{"/first Bearer typed"}) {
			t.Errorf("%d: asked %q", status, asked)
		}
	}
}
