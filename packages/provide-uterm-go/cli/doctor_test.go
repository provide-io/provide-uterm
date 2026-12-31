//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"encoding/json"
	"io"
	"net"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

func TestDoctorCommandSuccess(t *testing.T) {
	// Point dev token at a non-existent temp path so the check is deterministic.
	t.Setenv("UTERM_DEV_TOKEN_PATH", filepath.Join(t.TempDir(), "dev_token"))

	// Pick an ephemeral free port.
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("net.Listen: %v", err)
	}
	port := ln.Addr().(*net.TCPAddr).Port
	_ = ln.Close()

	var out, errw bytes.Buffer
	code := Execute([]string{"doctor", "--port", strconv.Itoa(port)}, &out, &errw)
	if code != 0 {
		t.Fatalf("doctor exit = %d, stderr=%q, stdout=%q", code, errw.String(), out.String())
	}
	report := out.String()
	for _, want := range []string{"[PASS]", "runtime", "pty", "port", "dev-token"} {
		if !strings.Contains(report, want) {
			t.Errorf("doctor report missing %q:\n%s", want, report)
		}
	}
}

func TestDoctorPortInUseWarns(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("net.Listen: %v", err)
	}
	defer func() { _ = ln.Close() }()
	port := ln.Addr().(*net.TCPAddr).Port

	chk := checkPortAvailable("127.0.0.1", port)
	if chk.Status != CheckWarn {
		t.Fatalf("bound port check = %+v, want WARN", chk)
	}
}

func TestDoctorDevTokenPermissions(t *testing.T) {
	dir := t.TempDir()

	// Missing file -> PASS
	missing := filepath.Join(dir, "missing_token")
	if chk := checkDevTokenPermissions(missing); chk.Status != CheckPass {
		t.Fatalf("missing token check = %+v, want PASS", chk)
	}

	// 0600 -> PASS
	tight := filepath.Join(dir, "tight_token")
	if err := os.WriteFile(tight, []byte("tok"), 0o600); err != nil {
		t.Fatalf("write tight: %v", err)
	}
	if chk := checkDevTokenPermissions(tight); chk.Status != CheckPass {
		t.Fatalf("0600 token check = %+v, want PASS", chk)
	}

	// 0644 -> WARN
	loose := filepath.Join(dir, "loose_token")
	if err := os.WriteFile(loose, []byte("tok"), 0o644); err != nil {
		t.Fatalf("write loose: %v", err)
	}
	if err := os.Chmod(loose, 0o644); err != nil {
		t.Fatalf("chmod loose: %v", err)
	}
	chk := checkDevTokenPermissions(loose)
	if chk.Status != CheckWarn || !strings.Contains(chk.Detail, "chmod 600") {
		t.Fatalf("0644 token check = %+v, want WARN with chmod 600 hint", chk)
	}
}

func TestDoctorExitNonZeroOnFail(t *testing.T) {
	orig := doctorChecksRunner
	t.Cleanup(func() { doctorChecksRunner = orig })
	doctorChecksRunner = func(int) []DoctorCheck {
		return []DoctorCheck{
			{Name: "runtime", Status: CheckFail, Detail: "broken"},
		}
	}
	var out, errw bytes.Buffer
	code := Execute([]string{"doctor"}, &out, &errw)
	if code == 0 {
		t.Fatal("expected non-zero exit when a doctor check fails")
	}
	if !strings.Contains(out.String(), "[FAIL]") {
		t.Fatalf("expected [FAIL] in output, got %q", out.String())
	}
}

func TestDoctorJSONFailure(t *testing.T) {
	orig := doctorChecksRunner
	t.Cleanup(func() { doctorChecksRunner = orig })
	doctorChecksRunner = func(int) []DoctorCheck { return []DoctorCheck{{Name: "runtime", Status: CheckFail, Detail: "broken"}} }
	var out, errw bytes.Buffer
	code := Execute([]string{"doctor", "--json"}, &out, &errw)
	if code != 1 || errw.Len() != 0 || strings.TrimSpace(out.String()) != `{"ok":false,"checks":[{"name":"runtime","status":"FAIL","message":"broken"}]}` {
		t.Fatalf("unexpected result: %d %q", code, out.String())
	}
}

func TestDoctorPortRange(t *testing.T) {
	for _, port := range []string{"-1", "65536"} {
		var out, errw bytes.Buffer
		if Execute([]string{"doctor", "--port", port}, &out, &errw) == 0 {
			t.Errorf("accepted port %s", port)
		}
	}
}

func TestDoctorJSON(t *testing.T) {
	dir := t.TempDir()
	t.Setenv("UTERM_FRONTEND_DIR", dir)
	token := filepath.Join(dir, "token")
	t.Setenv("UTERM_DEV_TOKEN_PATH", token)
	if err := os.WriteFile(token, []byte("private-value"), 0o600); err != nil {
		t.Fatal(err)
	}
	var out, errw bytes.Buffer
	if code := Execute([]string{"doctor", "--json", "--port", "0"}, &out, &errw); code != 0 || errw.Len() != 0 || strings.Contains(out.String(), "private-value") {
		t.Fatalf("unexpected diagnostics result: %d %s", code, errw.String())
	}
	var got struct {
		OK     bool
		Checks []map[string]string
	}
	if err := json.Unmarshal(out.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	names := []string{"runtime", "pty", "server", "frontend", "port", "dev-token"}
	if !got.OK || len(got.Checks) != len(names) {
		t.Fatal("incomplete doctor report")
	}
	for i, name := range names {
		c := got.Checks[i]
		if len(c) != 3 || c["name"] != name || c["message"] == "" || (c["status"] != "PASS" && c["status"] != "WARN") {
			t.Errorf("invalid check for %s", name)
		}
	}
	if got.Checks[3]["status"] != "WARN" {
		t.Error("empty frontend directory must warn")
	}
	if err := os.WriteFile(filepath.Join(dir, "vite-manifest.json"), []byte("{}"), 0o600); err != nil {
		t.Fatal(err)
	}
	if RunDoctorChecks(0)[3].Status != CheckPass {
		t.Fatal("frontend not detected")
	}
}

func TestDoctorWriteError(t *testing.T) {
	reader, writer := io.Pipe()
	_ = reader.Close()
	defer func() { _ = writer.Close() }()
	for _, args := range [][]string{{"doctor", "--port", "0"}, {"doctor", "--port", "0", "--json"}} {
		var errw bytes.Buffer
		if code := Execute(args, writer, &errw); code != 1 || errw.Len() == 0 {
			t.Errorf("failed output for %v returned %d", args, code)
		}
	}
}

func TestDoctorUnavailablePTYAndInvalidPathWarn(t *testing.T) {
	check := checkPTYSupport(func() (*os.File, *os.File, error) {
		return nil, nil, os.ErrPermission
	})
	if check.Status != CheckWarn || !strings.Contains(check.Detail, "PTY unavailable") {
		t.Fatalf("unavailable PTY: %+v", check)
	}
	check = checkDevTokenPermissions("invalid\x00path")
	if check.Status != CheckWarn || !strings.Contains(check.Detail, "cannot stat") {
		t.Fatalf("unreadable token path: %+v", check)
	}
}
