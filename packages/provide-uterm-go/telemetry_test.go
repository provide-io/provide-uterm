// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

package uterm_test

import (
	"bytes"
	"go/ast"
	"go/parser"
	"go/token"
	"io"
	"io/fs"
	"log/slog"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	ptel "github.com/provide-io/provide-telemetry/go"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/client"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/replay"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionlogger"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/shell"
)

type privateResponse struct{}

func (privateResponse) RoundTrip(req *http.Request) (*http.Response, error) {
	if req.Body != nil {
		_ = req.Body.Close()
	}
	return &http.Response{StatusCode: http.StatusBadGateway, Body: io.NopCloser(strings.NewReader(`{"error":"privateBody"}`))}, nil
}

// Default loggers must respect the host's telemetry preferences even when
// an embedding application never calls SetupTelemetry.
func TestLibraryTelemetry(t *testing.T) {
	const probe = "UTERM_TEST_TELEMETRY_LOG"
	if path := os.Getenv(probe); path != "" {
		before := slog.Default()
		hc := client.NewHijackClient("https://privateHost.invalid", client.WithHTTPClient(&http.Client{Transport: privateResponse{}}))
		if _, err := hc.GUIType(t.Context(), "privateWorker", "privateLease", "privateInput"); err == nil || !strings.Contains(err.Error(), "privateBody") {
			t.Fatal("caller did not get the API error")
		}
		if err := replay.ReplayLog(path, replay.ReplayOptions{Output: io.Discard}); err != nil {
			t.Fatal(err)
		}
		h := hub.NewTermHub(hub.TermHubConfig{})
		if _, err := h.RegisterBrowser(t.Context(), "privateWorker", "viewer", "viewer", false); err != nil {
			t.Fatal(err)
		}
		h.Shutdown()
		l := sessionlogger.New(recording.NewInMemoryStore(), sessionlogger.Options{MaxBytes: 1})
		if err := l.Start("example"); err != nil {
			t.Fatal(err)
		}
		if err := l.LogSend("privateKeys"); err != nil {
			t.Fatal(err)
		}
		if err := l.Stop(); err != nil {
			t.Fatal(err)
		}
		c := shell.NewUshellConnector("example", shell.ConnectorConfig{})
		c.Start()
		c.HandleInput(t.Context(), "help privateText\r")
		c.Stop()
		if ptel.GetRuntimeStatus().SetupDone || before != slog.Default() {
			t.Fatal("library reconfigured logging")
		}
		return
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(t.TempDir(), "privateFilename")
	if err := os.WriteFile(path, []byte("privateContents\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		level, rate string
		admitted    bool
	}{{"full", "1", true}, {"none", "1", false}, {"full", "0", false}} {
		t.Run(tc.level+tc.rate, func(t *testing.T) {
			cmd := exec.CommandContext(t.Context(), binary, "-test.run=^TestLibraryTelemetry$")
			cmd.Env = []string{probe + "=" + path, "PROVIDE_CONSENT_LEVEL=" + tc.level, "PROVIDE_SAMPLING_LOGS_RATE=" + tc.rate, "PROVIDE_LOG_LEVEL=DEBUG"}
			var out, logs bytes.Buffer
			cmd.Stdout, cmd.Stderr = &out, &logs
			if err := cmd.Run(); err != nil {
				t.Fatal(err)
			}
			if !strings.HasPrefix(out.String(), "PASS\n") {
				t.Fatal("unexpected protocol output")
			}
			if strings.Contains(logs.String(), "private") {
				t.Error("private input reached the log")
			}
			for _, msg := range []string{"HijackClient request failed", "replay_log", "terminal.session.registered", "session_logger_quota_reached", "dispatch"} {
				if strings.Contains(logs.String(), msg) != tc.admitted {
					t.Errorf("admission for %s should be %v", msg, tc.admitted)
				}
			}
		})
	}
}

// A call through the process default bypasses SDK admission before setup.
// Explicitly supplied *slog.Logger sinks remain the embedding host's choice.
func TestNoProcessDefaultLogging(t *testing.T) {
	err := filepath.WalkDir(".", func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() && (d.Name() == "vendor" || d.Name() == "testdata" || d.Name() == ".git") {
			return filepath.SkipDir
		}
		if !strings.HasSuffix(path, ".go") || strings.HasSuffix(path, "_test.go") {
			return nil
		}
		f, err := parser.ParseFile(token.NewFileSet(), path, nil, parser.SkipObjectResolution)
		if err != nil {
			return err
		}
		for _, imp := range f.Imports {
			if imp.Path.Value != "\"log/slog\"" {
				continue
			}
			alias := "slog"
			if imp.Name != nil {
				alias = imp.Name.Name
			}
			ast.Inspect(f, func(n ast.Node) bool {
				call, ok := n.(*ast.CallExpr)
				if !ok {
					return true
				}
				sel, ok := call.Fun.(*ast.SelectorExpr)
				if !ok {
					return true
				}
				pkg, ok := sel.X.(*ast.Ident)
				if !ok || pkg.Name != alias {
					return true
				}
				switch strings.TrimSuffix(sel.Sel.Name, "Context") {
				case "Default", "SetDefault", "Debug", "Info", "Warn", "Error", "Log", "LogAttrs":
					t.Errorf("%s uses %s.%s", path, alias, sel.Sel.Name)
				}
				return true
			})
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

func TestInjectedLoggerPrivacy(t *testing.T) {
	var got bytes.Buffer
	raw := slog.New(slog.NewTextHandler(&got, nil))
	h := hub.NewTermHub(hub.TermHubConfig{Logger: raw})
	defer h.Shutdown()
	if _, err := h.RegisterBrowser(t.Context(), "privateWorker", "privateClient", "viewer", false); err != nil {
		t.Fatal(err)
	}
	if strings.Count(got.String(), "terminal.session.registered") != 1 || strings.Contains(got.String(), "private") {
		t.Fatalf("unsafe host diagnostics: %s", got.String())
	}
	raw.Info("host_message", "owner", "privateOwner")
	if !strings.Contains(got.String(), "privateOwner") {
		t.Fatal("altered the host logger")
	}
}
