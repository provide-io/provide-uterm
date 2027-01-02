//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/creack/pty/v2"
	"github.com/spf13/cobra"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// CheckStatus represents the outcome of a single diagnostic check.
type CheckStatus string

const (
	CheckPass CheckStatus = "PASS"
	CheckWarn CheckStatus = "WARN"
	CheckFail CheckStatus = "FAIL"
)

// DoctorCheck is the result of a single diagnostic check run by `uterm doctor`.
type DoctorCheck struct {
	Name   string      `json:"name"`
	Status CheckStatus `json:"status"`
	Detail string      `json:"message"`
}

// doctorChecksRunner is swappable in tests to exercise the FAIL exit path.
var doctorChecksRunner = RunDoctorChecks

func checkGoRuntime() DoctorCheck {
	return DoctorCheck{
		Name:   "runtime",
		Status: CheckPass,
		Detail: fmt.Sprintf("Go %s (%s/%s)", runtime.Version(), runtime.GOOS, runtime.GOARCH),
	}
}

func checkPTYSupport(open func() (*os.File, *os.File, error)) DoctorCheck {
	ptmx, tty, err := open()
	if err != nil {
		return DoctorCheck{
			Name:   "pty",
			Status: CheckWarn,
			Detail: fmt.Sprintf("PTY unavailable: %v", err),
		}
	}
	_ = ptmx.Close()
	_ = tty.Close()
	return DoctorCheck{
		Name:   "pty",
		Status: CheckPass,
		Detail: "POSIX PTY allocation works",
	}
}

func checkFrontendAssets(dir string) DoctorCheck {
	if dir != "" {
		for _, path := range []string{"vite-manifest.json", filepath.Join(".vite", "manifest.json")} {
			if info, err := os.Stat(filepath.Join(dir, path)); err == nil && info.Mode().IsRegular() {
				return DoctorCheck{Name: "frontend", Status: CheckPass, Detail: "built frontend assets present"}
			}
		}
	}
	return DoctorCheck{Name: "frontend", Status: CheckWarn, Detail: "no Vite manifest in UTERM_FRONTEND_DIR (API-only mode still works)"}
}

func checkPortAvailable(host string, port int) DoctorCheck {
	addr := fmt.Sprintf("%s:%d", host, port)
	ln, err := net.Listen("tcp", addr)
	if err != nil {
		return DoctorCheck{
			Name:   "port",
			Status: CheckWarn,
			Detail: fmt.Sprintf("%s in use (%v)", addr, err),
		}
	}
	_ = ln.Close()
	return DoctorCheck{
		Name:   "port",
		Status: CheckPass,
		Detail: fmt.Sprintf("%s is available", addr),
	}
}

func checkDevTokenPermissions(path string) DoctorCheck {
	info, err := os.Stat(path)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return DoctorCheck{
				Name:   "dev-token",
				Status: CheckPass,
				Detail: fmt.Sprintf("%s not present (created on `uterm server` start)", path),
			}
		}
		return DoctorCheck{
			Name:   "dev-token",
			Status: CheckWarn,
			Detail: fmt.Sprintf("cannot stat %s: %v", path, err),
		}
	}
	mode := info.Mode().Perm()
	if mode&0o077 != 0 {
		return DoctorCheck{
			Name:   "dev-token",
			Status: CheckWarn,
			Detail: fmt.Sprintf("%s has mode %04o; tighten with `chmod 600 %s`", path, mode, path),
		}
	}
	return DoctorCheck{
		Name:   "dev-token",
		Status: CheckPass,
		Detail: fmt.Sprintf("%s (mode %04o)", path, mode),
	}
}

// RunDoctorChecks runs all `uterm doctor` diagnostic checks and returns their
// results. Port of provide.uterm.cli.doctor.run_doctor_checks.
func RunDoctorChecks(port int) []DoctorCheck {
	return []DoctorCheck{
		checkGoRuntime(),
		checkPTYSupport(pty.Open),
		{Name: "server", Status: CheckPass, Detail: "provide-uterm-go " + Version + " (net/http server included)"},
		checkFrontendAssets(os.Getenv("UTERM_FRONTEND_DIR")),
		checkPortAvailable(serverconfig.ServerHostDefault, port),
		checkDevTokenPermissions(serverauth.ResolvedTokenPath("")),
	}
}

// FormatDoctorReport formats diagnostic checks into a concise [PASS]/[WARN]/[FAIL] table.
func FormatDoctorReport(checks []DoctorCheck) string {
	nameWidth := 8
	if len(checks) > 0 {
		nameWidth = 0
		for _, c := range checks {
			if len(c.Name) > nameWidth {
				nameWidth = len(c.Name)
			}
		}
	}
	lines := make([]string, 0, len(checks))
	for _, c := range checks {
		lines = append(lines, fmt.Sprintf("[%-4s] %-*s  %s", c.Status, nameWidth, c.Name, c.Detail))
	}
	return strings.Join(lines, "\n")
}

func newDoctorCmd() *cobra.Command {
	cmd := &cobra.Command{
		Args:         cobra.NoArgs,
		Use:          "doctor",
		Short:        "check runtime, PTY, server, frontend, port and token permissions",
		Long:         "Run environment and installation diagnostics for provide-uterm.",
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			port, _ := cmd.Flags().GetUint16("port")
			checks := doctorChecksRunner(int(port))
			ok := true
			for _, c := range checks {
				if c.Status == CheckFail {
					ok = false
					break
				}
			}
			if machine, _ := cmd.Flags().GetBool("json"); machine {
				report := struct {
					OK     bool          `json:"ok"`
					Checks []DoctorCheck `json:"checks"`
				}{ok, checks}
				if err := json.NewEncoder(cmd.OutOrStdout()).Encode(report); err != nil {
					return err
				}
			} else if _, err := io.WriteString(cmd.OutOrStdout(), FormatDoctorReport(checks)+"\n"); err != nil {
				return err
			}
			if !ok {
				return &silentError{}
			}
			return nil
		},
	}
	cmd.Flags().Bool("json", false, "write machine-readable diagnostics as JSON")
	cmd.Flags().Uint16("port", serverconfig.ServerPortDefault,
		fmt.Sprintf("server port to check for availability (default: %d)", serverconfig.ServerPortDefault))
	return cmd
}
