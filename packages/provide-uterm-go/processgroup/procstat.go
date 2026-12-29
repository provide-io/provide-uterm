//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package processgroup

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

// procRoot is where the kernel lists the processes, swappable in tests. A host
// without it (macOS) lists none.
var procRoot = "/proc"

// ProcStat returns the fields of /proc/<pid>/stat that follow the command name,
// from field 3, the state; false when there is no such process, or no /proc. The
// command name is in parentheses and may itself hold spaces and parentheses,
// which is why nothing before the last ")" is split.
func ProcStat(pid int) ([]string, bool) {
	if pid <= 0 {
		return nil, false
	}
	raw, err := os.ReadFile(filepath.Join(procRoot, strconv.Itoa(pid), "stat"))
	if err != nil {
		return nil, false
	}
	text := string(raw)
	end := strings.LastIndex(text, ")")
	return strings.Fields(text[end+1:]), end >= 0
}
