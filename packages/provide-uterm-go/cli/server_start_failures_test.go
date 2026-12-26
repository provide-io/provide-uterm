//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// A server that cannot start says why and ends, also once its database is open and its
// listeners run.
func TestAServerThatCannotStartEnds(t *testing.T) {
	taken, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = taken.Close() }()
	for why, one := range map[string]struct{ settings, says string }{
		"the port is taken": {
			fmt.Sprintf("[server]\nport = %d\n[pam]\nnotify_socket = %q\n",
				taken.Addr().(*net.TCPAddr).Port, shortCaptureDir(t)+"/n.sock"),
			"address already in use",
		},
		"the audit log cannot be written": {
			fmt.Sprintf("[audit]\nchain_enabled = true\nchain_file = %q\n", os.Args[0]+"/audit.log"), "not a directory",
		},
	} {
		t.Run(why, func(t *testing.T) {
			dir := t.TempDir()
			database := filepath.Join(dir, "uterm.db")
			config := fmt.Sprintf("%s[control_plane]\nbackend = \"sqlite\"\ndatabase_url = %q\n", one.settings, "sqlite:///"+database)
			path := filepath.Join(dir, "server.toml")
			if err := os.WriteFile(path, []byte(config), 0o600); err != nil {
				t.Fatal(err)
			}
			ended := make(chan error, 1)
			go func() { ended <- runServer(context.Background(), path, "", 0, "") }()
			select {
			case err := <-ended:
				if err == nil || !strings.Contains(err.Error(), one.says) {
					t.Errorf("it ended with %v, want %q", err, one.says)
				}
			case <-time.After(20 * time.Second):
				t.Fatal("it neither runs nor ends")
			}
			if _, err := os.Stat(database); err != nil {
				t.Errorf("it ended before the database was open: %v", err)
			}
			// What a database keeps beside it while it is open goes when it is closed.
			if _, err := os.Stat(database + "-wal"); !os.IsNotExist(err) {
				t.Errorf("the database is still open: %v", err)
			}
		})
	}
}
