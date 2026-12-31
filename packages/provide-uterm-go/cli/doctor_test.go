//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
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

func TestDoctorPortRange(t *testing.T) {
	for _, port := range []string{"-1", "65536"} {
		var out, errw bytes.Buffer
		if Execute([]string{"doctor", "--port", port}, &out, &errw) == 0 {
			t.Errorf("accepted port %s", port)
		}
	}
}
