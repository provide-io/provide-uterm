//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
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
	var golden struct {
		Tokens []struct {
			Name, Host string
			Argv       []string
			Token      string
		}
	}
	raw, err := os.ReadFile(sharedcorpus.Path(t, "watch_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &golden); err != nil {
		t.Fatal(err)
	}
	if len(golden.Tokens) < 31 {
		t.Fatalf("%d calls", len(golden.Tokens))
	}
	for _, tc := range golden.Tokens {
		for i := range tc.Argv {
			tc.Argv[i] = strings.NewReplacer("{default}", byDefault, "{other}", other).Replace(tc.Argv[i])
		}
		cmd := newWatchCmd()
		if err := cmd.ParseFlags(tc.Argv); err != nil {
			t.Fatal(err)
		}
		flag := func(name string) string { return cmd.Flag(name).Value.String() }
		wsURL, header, err := watchDial(cmd.Flags().Arg(0), flag("server"), flag("token"), flag("token-file"))
		if err != nil {
			t.Fatalf("%v: %v", tc.Argv, err)
		}
		asked, err := url.Parse(wsURL)
		if err != nil {
			t.Fatal(err)
		}
		if got := strings.TrimPrefix(header.Get("Authorization"), "Bearer "); !strings.EqualFold(asked.Hostname(), tc.Host) || got != tc.Token {
			t.Errorf("%s: %q to %s, want %q to %s", tc.Name, got, asked.Hostname(), tc.Token, tc.Host)
		}
	}
	if onThisMachine("http://[::1/s/t1") {
		t.Error("a link that cannot be read leads to this machine")
	}
}

// The commands take a redirect for the answer of the server that was named, and bring
// its token nowhere else: neither when a tunnel is registered nor on its WebSocket.
func TestACommandAsksOnceWhereverItIsSent(t *testing.T) {
	ask := map[string]func(server string) error{
		"registration": func(server string) error {
			_, err := createTunnel(context.Background(), server, nil, "typed", "agent")
			return err
		},
		"tunnel": func(server string) error {
			return tunnelclient.NewClient(server, "typed").Connect(context.Background())
		},
		"watch": func(server string) error {
			program, ended := runWatchProgram(t, "horizontal")
			watchWSLoop(context.Background(), server, http.Header{"Authorization": {"Bearer typed"}}, program, 1<<20)
			program.Quit()
			if model := (<-ended).(watchModel); model.connected {
				return nil
			}
			return errors.New("not connected")
		},
	}
	for name, ask := range ask {
		for _, status := range []int{301, 302, 303, 307, 308, 403} {
			var asked []string
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				asked = append(asked, r.URL.Path+" "+r.Header.Get("Authorization"))
				if len(asked) > 1 {
					return // the second time it would do
				}
				w.Header().Set("Location", "/elsewhere")
				w.WriteHeader(status)
				_, _ = w.Write([]byte("{}"))
			}))
			err := ask(server.URL)
			server.Close()
			if err == nil || len(asked) != 1 || !strings.HasSuffix(asked[0], " Bearer typed") {
				t.Errorf("%s, %d: %v, asked %q", name, status, err, asked)
			}
		}
	}
}
