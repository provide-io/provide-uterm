//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package sqlite

import (
	"context"
	"database/sql"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"unicode/utf8"

	_ "modernc.org/sqlite" // pure-Go SQLite driver; registers "sqlite".
)

// ConnectionError is returned when a SQLite control-plane connection cannot be
// initialized. Port of control.plane.sqlite.connection.SqliteConnectionError.
type ConnectionError struct{ msg string }

func (e *ConnectionError) Error() string { return e.msg }

// memoryURL names a database that is gone when the engine closes.
const memoryURL = ":memory:"

// ResolveDatabasePath resolves a SQLite database URL or filesystem path to a
// connectable path. Port of control.plane.sqlite.connection.resolve_database_path.
//
// A URL that names no file is refused, and not repeated: it may hold a password.
// That is any other scheme://, which taken for a path would make directories
// named after the parts of the URL and start on an empty database in them, and a
// host, which is almost always sqlite://path written for sqlite:///path.
func ResolveDatabasePath(databaseURL string) (string, error) {
	if databaseURL == memoryURL || databaseURL == "file::memory:" {
		return memoryURL, nil
	}
	scheme, rest, _ := strings.Cut(databaseURL, ":")
	if !strings.EqualFold(scheme, "sqlite") && !strings.EqualFold(scheme, "sqlite+aiosqlite") {
		// One letter is a Windows drive, and with a separator in it it is a path.
		if strings.HasPrefix(rest, "//") && len(scheme) != 1 && !strings.ContainsAny(scheme, `/\`) {
			return "", refusedURL("the database URL is of no kind the sqlite backend opens (use a path or ")
		}
		return databaseURL, nil
	}
	if end := strings.IndexAny(rest, "?#"); end >= 0 {
		rest = rest[:end]
	}
	host, path := "", rest
	if after, ok := strings.CutPrefix(rest, "//"); ok {
		slash := strings.IndexByte(after, '/')
		if slash < 0 {
			slash = len(after)
		}
		host, path = after[:slash], after[slash:]
	}
	path = percentDecode(path)
	switch {
	case !utf8.ValidString(path):
		return "", refusedURL("the database URL does not decode to UTF-8 (use a path or ")
	case host == memoryURL:
		return memoryURL, nil
	case isDrive(host):
		return host + path, nil
	case host != "":
		return "", refusedURL("sqlite URL has an unsupported host component (use ")
	case path == "" || path == "/:memory:" || path == memoryURL:
		return memoryURL, nil
	case len(path) >= 3 && isDrive(path[1:3]) && (len(path) == 3 || strings.ContainsRune(`/\`, rune(path[3]))):
		return path[1:], nil // sqlite:///C:/db: the drive is the root
	}
	return path, nil
}

func refusedURL(why string) error {
	return &ConnectionError{msg: why + "the 3-slash form, e.g. sqlite:///path/to/db)"}
}

// isDrive reports whether text is a Windows drive, such as C:.
func isDrive(text string) bool {
	return len(text) == 2 && text[1] == ':' && ('a' <= text[0]|0x20 && text[0]|0x20 <= 'z')
}

// percentDecode decodes %XX escapes once, leaving an incomplete one as written.
func percentDecode(text string) string {
	var out strings.Builder
	for i := 0; i < len(text); i++ {
		if text[i] == '%' && i+3 <= len(text) {
			if b, err := hex.DecodeString(text[i+1 : i+3]); err == nil {
				out.WriteByte(b[0])
				i += 2
				continue
			}
		}
		out.WriteByte(text[i])
	}
	return out.String()
}

// conn is a live connection wrapper holding the single dedicated *sql.Conn that
// mirrors Python's one aiosqlite connection. All engine and store I/O runs on
// this conn; serialization is provided by the engine's tx-lock.
type conn struct {
	db   *sql.DB
	conn *sql.Conn
}

// connectSQLite opens a SQLite connection with the baseline bootstrap pragmas
// applied. Port of control.plane.sqlite.connection.connect_sqlite.
func connectSQLite(ctx context.Context, driverName, databaseURL string, busyTimeoutMS int, wal bool) (*conn, error) {
	dbPath, err := ResolveDatabasePath(databaseURL)
	if err != nil {
		return nil, err
	}
	if dbPath != memoryURL {
		if dir := filepath.Dir(expandUser(dbPath)); dir != "" {
			if err := os.MkdirAll(dir, 0o755); err != nil {
				return nil, &ConnectionError{msg: fmt.Sprintf(
					"failed to initialize sqlite control-plane connection: %v", err)}
			}
		}
	}
	// MaxOpenConns(1) + a single grabbed *sql.Conn reproduces Python's single
	// aiosqlite connection: BEGIN IMMEDIATE and its COMMIT run on the same conn.
	db, err := sql.Open(driverName, dbPath)
	if err != nil {
		return nil, &ConnectionError{msg: fmt.Sprintf(
			"failed to initialize sqlite control-plane connection: %v", err)}
	}
	db.SetMaxOpenConns(1)
	c, err := db.Conn(ctx)
	if err != nil {
		_ = db.Close()
		return nil, &ConnectionError{msg: fmt.Sprintf(
			"failed to initialize sqlite control-plane connection: %v", err)}
	}
	if _, err := c.ExecContext(ctx, fmt.Sprintf("PRAGMA busy_timeout=%d", busyTimeoutMS)); err != nil {
		_ = c.Close()
		_ = db.Close()
		return nil, &ConnectionError{msg: fmt.Sprintf(
			"failed to initialize sqlite control-plane connection: %v", err)}
	}
	if wal && dbPath != memoryURL {
		if _, err := c.ExecContext(ctx, "PRAGMA journal_mode=WAL"); err != nil {
			_ = c.Close()
			_ = db.Close()
			return nil, &ConnectionError{msg: fmt.Sprintf(
				"failed to initialize sqlite control-plane connection: %v", err)}
		}
	}
	return &conn{db: db, conn: c}, nil
}

// close releases the dedicated conn and the pool.
func (c *conn) close() error {
	err := c.conn.Close()
	if dbErr := c.db.Close(); dbErr != nil && err == nil {
		err = dbErr
	}
	return err
}

// expandUser expands a leading ~ to the user's home directory, mirroring
// Python's Path.expanduser() used before mkdir.
func expandUser(p string) string {
	if p == "~" || strings.HasPrefix(p, "~/") {
		if home, err := os.UserHomeDir(); err == nil {
			if p == "~" {
				return home
			}
			return filepath.Join(home, p[2:])
		}
	}
	return p
}
