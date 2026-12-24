//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package fileio provides file I/O helpers for secure recording sinks, BBS
// screen files, and color palettes. Port of provide.uterm.file_io.
package fileio

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ansi"
)

// ensureOwnerOnlyDir creates directory and any missing parents with mode.
//
// Python applies mode to the last directory only and leaves new parents to the
// umask (0755 as a rule). Go keeps the stricter mode for all of them: nothing
// on the wire depends on it, and loosening a recording path is not worth
// parity.
func ensureOwnerOnlyDir(directory string, mode os.FileMode) error {
	if err := os.MkdirAll(directory, mode); err != nil {
		return err
	}
	// MkdirAll only applies the mode when it creates the directory — a
	// pre-existing world-readable dir would stay that way. Re-tighten
	// unconditionally so recording filenames are never enumerable by other
	// local users.
	return os.Chmod(directory, mode)
}

// SecureOpenAppend creates/opens path for append with owner-only permissions
// and no symlink following:
//
//   - O_NOFOLLOW refuses to open a symlink at the target path, so an attacker
//     who pre-creates one cannot redirect writes; a symlinked recording path
//     is an attack or misconfiguration and fails loudly (ELOOP).
//   - The create mode only applies on creation, so a pre-existing loose file
//     would keep its mode; fchmod on the just-opened fd re-tightens it to
//     0600 with no TOCTOU race (it targets the fd, not the path).
//   - A regular-file check rejects a fifo/device pre-created at the path.
//   - O_NONBLOCK keeps the open of a fifo with no reader from waiting for one;
//     it fails with ENXIO instead. It has no effect on a regular file.
func SecureOpenAppend(path string) (*os.File, error) {
	return SecureOpenAppendMode(path, 0o600, 0o700)
}

// SecureOpenAppendMode is SecureOpenAppend with explicit file and directory
// modes.
func SecureOpenAppendMode(path string, mode, dirMode os.FileMode) (*os.File, error) {
	if err := ensureOwnerOnlyDir(filepath.Dir(path), dirMode); err != nil {
		return nil, err
	}
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_APPEND|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, mode)
	if err != nil {
		return nil, err
	}
	info, err := statFile(f)
	if err != nil {
		_ = f.Close()
		return nil, err
	}
	if !info.Mode().IsRegular() {
		_ = f.Close()
		return nil, fmt.Errorf("refusing to open non-regular recording sink: %s", path)
	}
	if err := chmodFile(f, mode); err != nil {
		_ = f.Close()
		return nil, err
	}
	return f, nil
}

// statFile and chmodFile are indirection points so tests can exercise the
// fd-level error paths, which cannot be triggered deterministically through
// the filesystem.
var (
	statFile  = func(f *os.File) (os.FileInfo, error) { return f.Stat() }
	chmodFile = func(f *os.File, mode os.FileMode) error { return f.Chmod(mode) }
)

// LoadANS loads a .ans file (BBS ANSI art) as latin-1 text: every byte maps
// one-to-one onto codepoints U+0000-U+00FF.
func LoadANS(path string) (string, error) {
	raw, err := os.ReadFile(path)
	if err != nil {
		return "", err
	}
	runes := make([]rune, len(raw))
	for i, b := range raw {
		runes[i] = rune(b)
	}
	return string(runes), nil
}

var universalNewlines = strings.NewReplacer("\r\n", "\n", "\r", "\n")

// LoadTxt loads a plain UTF-8 text file with universal newlines ("\r\n" and
// "\r" become "\n"), as Python's Path.read_text does. Invalid UTF-8 is an error.
func LoadTxt(path string) (string, error) {
	raw, err := os.ReadFile(path)
	if err != nil {
		return "", err
	}
	if !utf8.Valid(raw) {
		return "", fmt.Errorf("text file is not valid UTF-8: %s", path)
	}
	return universalNewlines.Replace(string(raw)), nil
}

// paletteValue reads one palette entry from its JSON literal. The literal, not
// a decoded float64, is what tells the integer 1 from the float 1.0, which
// Python rejects. Booleans count because Python's bool is an int.
func paletteValue(literal string) (int, bool) {
	switch literal {
	case "true":
		return 1, true
	case "false":
		return 0, true
	}
	n, err := strconv.Atoi(literal)
	return n, err == nil && n >= 0 && n <= 255
}

// LoadPalette loads a JSON 256-color palette (list of 16 ints 0-255). An
// empty path returns a copy of ansi.DefaultPalette.
func LoadPalette(path string) ([]int, error) {
	if path == "" {
		out := make([]int, len(ansi.DefaultPalette))
		copy(out, ansi.DefaultPalette)
		return out, nil
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	var data []json.RawMessage
	if err := json.Unmarshal(raw, &data); err != nil || len(data) != 16 {
		return nil, fmt.Errorf("palette map must be a JSON list of 16 integers")
	}
	out := make([]int, 0, 16)
	for _, v := range data {
		n, ok := paletteValue(string(bytes.TrimSpace(v)))
		if !ok {
			return nil, fmt.Errorf("palette map values must be integers in 0..255")
		}
		out = append(out, n)
	}
	return out, nil
}
