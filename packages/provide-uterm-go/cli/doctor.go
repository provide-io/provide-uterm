//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"runtime"
	"strings"

	"github.com/creack/pty"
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
	Name   string
	Status CheckStatus
	Detail string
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

func checkPTYSupport() DoctorCheck {
	ptmx, tty, err := pty.Open()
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
		checkPTYSupport(),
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
		Short:        "check environment, PTY support, port availability, and token permissions",
		Long:         "Run environment and installation diagnostics for provide-uterm.",
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			port, _ := cmd.Flags().GetUint16("port")
			checks := doctorChecksRunner(int(port))
			if _, err := io.WriteString(cmd.OutOrStdout(), FormatDoctorReport(checks)+"\n"); err != nil {
				return err
			}
			for _, c := range checks {
				if c.Status == CheckFail {
					return &silentError{}
				}
			}
			return nil
		},
	}
	cmd.Flags().Uint16("port", serverconfig.ServerPortDefault,
		fmt.Sprintf("server port to check for availability (default: %d)", serverconfig.ServerPortDefault))
	return cmd
}
