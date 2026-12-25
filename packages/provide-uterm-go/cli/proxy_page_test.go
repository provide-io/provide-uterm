//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"context"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
)

// proxyPageManifest is what a build of the terminal looks like.
const proxyPageManifest = `{
	"terminal.html": {"file": "assets/page.js", "css": ["assets/page-A.css", "assets/page-B.css"]},
	"src/terminal.ts": {"file": "assets/terminal_script-A.js"}
}`

// frontendWith makes a frontend directory with these files.
func frontendWith(t *testing.T, files map[string]string) string {
	t.Helper()
	root := t.TempDir()
	for name, text := range files {
		path := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(path), 0o750); err != nil {
			t.Fatalf("mkdir: %v", err)
		}
		if err := os.WriteFile(path, []byte(text), 0o600); err != nil {
			t.Fatalf("write: %v", err)
		}
	}
	return root
}

// startProxyCommand runs `uterm proxy` as main does and returns the address of
// the page it announces.
func startProxyCommand(t *testing.T, remotePort int, more ...string) string {
	t.Helper()
	cmd := newProxyCmd()
	out, shown := io.Pipe()
	cmd.SetOut(shown)
	cmd.SetErr(io.Discard)
	cmd.SetArgs(append([]string{"127.0.0.1", strconv.Itoa(remotePort), "--bind", "127.0.0.1", "--port", "0"}, more...))
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() {
		err := cmd.ExecuteContext(ctx)
		_ = shown.CloseWithError(io.EOF)
		done <- err
	}()
	t.Cleanup(func() {
		cancel()
		if err := <-done; err != nil {
			t.Errorf("proxy = %v", err)
		}
	})

	var seen bytes.Buffer
	page := regexp.MustCompile(`(?m)^ {2}terminal {3}(http://127\.0\.0\.1:[1-9]\d*/)\n`)
	buf := make([]byte, 512)
	for {
		n, err := out.Read(buf)
		seen.Write(buf[:n])
		if found := page.FindSubmatch(seen.Bytes()); found != nil {
			return string(found[1])
		}
		if err != nil {
			t.Fatalf("the page was never announced: %v: %q", err, seen.String())
		}
	}
}

func getPage(t *testing.T, url string) (*http.Response, string) {
	t.Helper()
	resp, err := http.Get(url) //nolint:noctx,gosec // test
	if err != nil {
		t.Fatalf("get %s: %v", url, err)
	}
	defer func() { _ = resp.Body.Close() }()
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		t.Fatalf("read %s: %v", url, err)
	}
	return resp, string(body)
}

func TestProxyFrontPageOpensATerminalOnThePath(t *testing.T) {
	names := []string{"assets/page-A.css", "assets/page-B.css", "assets/terminal_script-A.js"}
	files := map[string]string{"vanilla-manifest.json": proxyPageManifest}
	for _, name := range names {
		files[name] = name
	}
	_, remote := startEchoServer(t, []byte("READY"))
	base := startProxyCommand(t, remote, "--frontend-dir", frontendWith(t, files), "--path", `/ws/</script>'"&`)

	resp, page := getPage(t, base)
	if resp.StatusCode != http.StatusOK || resp.Header.Get("Content-Type") != "text/html; charset=utf-8" {
		t.Fatalf("page = %d %q", resp.StatusCode, resp.Header.Get("Content-Type"))
	}
	for _, part := range []string{
		"<title>uterm \u2014 127.0.0.1:" + strconv.Itoa(remote) + "</title>",
		"<link rel='stylesheet' href='/static/assets/page-A.css'>",
		"<link rel='stylesheet' href='/static/assets/page-B.css'>",
		"/lib/xterm.js'",
		"/lib/addon-fit.js'",
		"<script type='module' src='/static/assets/terminal_script-A.js'></script>",
		"<div id='app'></div>",
		// As data: it neither ends the element nor the string it is in.
		`"wsUrl":"/ws/\u003c/script\u003e'\"\u0026"`,
	} {
		if !strings.Contains(page, part) {
			t.Errorf("no %s in %s", part, page)
		}
	}
	// Every file the page loads from here is there.
	for _, name := range names {
		if resp, body := getPage(t, base+"static/"+name); resp.StatusCode != http.StatusOK || body != name {
			t.Errorf("%s = %d %q", name, resp.StatusCode, body)
		}
	}
}

func TestProxyServesTheSocketBesideThePage(t *testing.T) {
	_, remote := startEchoServer(t, []byte("READY"))
	frontend := frontendWith(t, map[string]string{".vite/vanilla-manifest.json": proxyPageManifest})
	// The socket's path may be the page's own.
	for _, path := range []string{"/ws/terminal", "/"} {
		base := startProxyCommand(t, remote, "--frontend-dir", frontend, "--path", path)
		if resp, _ := getPage(t, base); resp.StatusCode != http.StatusOK {
			t.Fatalf("page beside %s = %d", path, resp.StatusCode)
		}
		ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
		defer cancel()
		conn, resp, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(strings.TrimSuffix(base, "/"), "http")+path, nil)
		if resp != nil && resp.Body != nil {
			_ = resp.Body.Close()
		}
		if err != nil {
			t.Fatalf("dial %s: %v", path, err)
		}
		readUntil(t, conn, []byte("READY"))
		_ = conn.CloseNow()
	}
}

func TestProxyServesTheFrontendBelowStaticAndNothingElse(t *testing.T) {
	_, remote := startEchoServer(t, nil)
	root := frontendWith(t, map[string]string{
		"site/vanilla-manifest.json": proxyPageManifest,
		"site/assets/a b.js":         "script",
		"secret":                     "secret",
	})
	base := startProxyCommand(t, remote, "--frontend-dir", filepath.Join(root, "site"))

	resp, body := getPage(t, base+"static/assets/a%20b.js")
	if resp.StatusCode != http.StatusOK || body != "script" ||
		resp.Header.Get("Content-Type") != "text/javascript; charset=utf-8" {
		t.Fatalf("file = %d %q %q", resp.StatusCode, resp.Header.Get("Content-Type"), body)
	}
	for _, path := range []string{
		"static/%2e%2e/secret",
		"static/..%2fsecret",
		"static/none.js",
		"static/",
		"static/assets",
		"static/assets/",
		"assets/a%20b.js",
		"other",
		"ws/terminal",
	} {
		if resp, body := getPage(t, base+path); resp.StatusCode != http.StatusNotFound || strings.Contains(body, "secret") {
			t.Errorf("%s = %d %q", path, resp.StatusCode, body)
		}
	}
}

func TestProxyRefusesADirectoryWithoutTheTerminal(t *testing.T) {
	for _, files := range []map[string]string{
		{},
		{"vanilla-manifest.json": "{}"},
		{"vanilla-manifest.json": "nonsense"},
		{"vanilla-manifest.json": `{"src/terminal.ts": {"css": []}}`},
	} {
		var out, errw bytes.Buffer
		args := []string{"proxy", "127.0.0.1", "23", "--bind", "127.0.0.1", "--port", "0", "--frontend-dir", frontendWith(t, files)}
		if code := Execute(args, &out, &errw); code != 1 || out.Len() != 0 {
			t.Errorf("%v: code %d, out %q", files, code, out.String())
		}
		if !strings.Contains(errw.String(), "no terminal page in ") {
			t.Errorf("%v: err %q", files, errw.String())
		}
	}
}
