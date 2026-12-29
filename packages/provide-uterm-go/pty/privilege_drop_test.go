//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"math"
	"strconv"
	"testing"
)

// The kernel takes 32-bit ids, so 4294967296 is root there, and 4294967295 is
// "leave this id alone": either would keep the server's own privileges.
func TestResolveRefusesIDsTheKernelCannotHold(t *testing.T) {
	for _, id := range []int{1 << 32, 1<<32 + 501, math.MaxUint32, -1, -1 << 32} {
		for _, allowRoot := range []bool{false, true} {
			m := NewUidMap(map[string]string{"alice": strconv.Itoa(id)}, allowRoot)
			for name, opts := range map[string]ResolveOpts{
				"run_as_uid":     {RunAsUID: intPtr(id)},
				"run_as_gid":     {RunAsUID: intPtr(4242), RunAsGID: intPtr(id)},
				"run_as":         {RunAs: strPtr(strconv.Itoa(id))},
				"run_as gid":     {RunAs: strPtr("4242:" + strconv.Itoa(id))},
				"table":          {},
				"named user gid": {RunAs: strPtr("nobody"), RunAsGID: intPtr(id)},
			} {
				if r, err := m.Resolve("alice", opts); err == nil || !IsUidMapError(err) {
					t.Errorf("%s %d (allow_root %v) = %+v, %v; want a UidMapError", name, id, allowRoot, r, err)
				}
			}
		}
	}
}

// spawnPTY is the last step before the child: it refuses an id too, whoever
// resolved it.
func TestSpawnRefusesIDsTheKernelCannotHold(t *testing.T) {
	for _, resolved := range []*ResolvedUser{{UID: 1 << 32, GID: 1000}, {UID: 1000, GID: 1 << 32}} {
		if child, err := spawnPTY("/bin/sh", nil, nil, resolved, 80, 24); err == nil {
			_ = child.cmd.Process.Kill()
			_ = child.master.Close()
			t.Errorf("spawned as %+v", resolved)
		}
	}
}

// An identity key of the wrong type must fail, not count as absent: absent
// means the child runs as the server's user, or that PAM is not asked.
func TestConnectorRefusesMistypedIdentity(t *testing.T) {
	for _, key := range []string{"username", "password"} {
		for _, value := range []any{1000, float64(0), true, []any{"alice"}} {
			_, err := NewPTYConnector("s", "d", map[string]any{"command": "/bin/sh", key: value})
			assertErr(t, err, key+" must be a string")
		}
		if _, err := NewPTYConnector("s", "d", map[string]any{"command": "/bin/sh", key: nil}); err != nil {
			t.Errorf("null %s: %v", key, err)
		}
	}
	for _, value := range []any{1000.5, math.NaN(), true, []any{"alice"}} {
		_, err := NewPTYConnector("s", "d", map[string]any{"command": "/bin/sh", "run_as": value})
		assertErr(t, err, "run_as must be a string or an integer")
	}
	for _, key := range []string{"run_as_uid", "run_as_gid"} {
		for _, value := range []any{1000.5, math.NaN(), math.Inf(1), 1e300, "1000", true} {
			_, err := NewPTYConnector("s", "d", map[string]any{"command": "/bin/sh", key: value})
			assertErr(t, err, key+" must be an integer")
		}
	}
}
