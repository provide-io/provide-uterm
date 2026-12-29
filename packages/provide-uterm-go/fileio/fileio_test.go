//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package fileio

import (
	"bytes"
	"encoding/json"
	"errors"
	"log/slog"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ansi"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestSecureOpenAppendCreatesOwnerOnly(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "nested", "rec")
	path := filepath.Join(dir, "s.jsonl")
	f, err := SecureOpenAppend(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = f.Close() }()
	if _, err := f.WriteString("x\n"); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if perm := info.Mode().Perm(); perm != 0o600 {
		t.Fatalf("file perm = %o", perm)
	}
	dinfo, err := os.Stat(dir)
	if err != nil {
		t.Fatal(err)
	}
	if perm := dinfo.Mode().Perm(); perm != 0o700 {
		t.Fatalf("dir perm = %o", perm)
	}
}

// TestSecureOpenAppendCreatesOwnerOnlyParents pins a deliberate difference from
// Python, which leaves "a" and "a/b" to the umask here.
func TestSecureOpenAppendCreatesOwnerOnlyParents(t *testing.T) {
	base := t.TempDir()
	f, err := SecureOpenAppend(filepath.Join(base, "a", "b", "c", "s.jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	_ = f.Close()
	for _, dir := range []string{"a", "a/b", "a/b/c"} {
		info, err := os.Stat(filepath.Join(base, dir))
		if err != nil {
			t.Fatal(err)
		}
		if perm := info.Mode().Perm(); perm != 0o700 {
			t.Errorf("%s perm = %o, want 700", dir, perm)
		}
	}
}

func TestSecureOpenAppendRetightensExisting(t *testing.T) {
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "loose.jsonl")
	if err := os.WriteFile(path, []byte("old\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	f, err := SecureOpenAppend(path)
	if err != nil {
		t.Fatal(err)
	}
	_ = f.Close()
	info, _ := os.Stat(path)
	if perm := info.Mode().Perm(); perm != 0o600 {
		t.Fatalf("file perm = %o", perm)
	}
	dinfo, _ := os.Stat(dir)
	if perm := dinfo.Mode().Perm(); perm != 0o700 {
		t.Fatalf("dir perm = %o", perm)
	}
	// Append mode preserved existing content.
	raw, _ := os.ReadFile(path)
	if string(raw) != "old\n" {
		t.Fatalf("content = %q", raw)
	}
}

func TestSecureOpenAppendRefusesSymlink(t *testing.T) {
	dir := t.TempDir()
	target := filepath.Join(dir, "target")
	if err := os.WriteFile(target, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(dir, "link.jsonl")
	if err := os.Symlink(target, link); err != nil {
		t.Fatal(err)
	}
	if _, err := SecureOpenAppend(link); err == nil {
		t.Fatal("expected ELOOP for symlinked recording path")
	}
}

func TestSecureOpenAppendRefusesNonRegular(t *testing.T) {
	dir := t.TempDir()
	fifo := filepath.Join(dir, "pipe.jsonl")
	if err := syscall.Mkfifo(fifo, 0o600); err != nil {
		t.Fatal(err)
	}
	// A write-only fifo open blocks until a reader appears; hold a
	// non-blocking reader so SecureOpenAppend reaches the S_ISREG check.
	rfd, err := syscall.Open(fifo, syscall.O_RDONLY|syscall.O_NONBLOCK, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = syscall.Close(rfd) }()
	if _, err := SecureOpenAppend(fifo); err == nil {
		t.Fatal("expected error for non-regular sink")
	}
}

// TestSecureOpenAppendReaderlessFifoDoesNotBlock: a plain write-only open of a
// fifo waits for a reader, so one planted at a recording path would hang the
// caller before the regular-file check could refuse it.
func TestSecureOpenAppendReaderlessFifoDoesNotBlock(t *testing.T) {
	fifo := filepath.Join(t.TempDir(), "pipe.jsonl")
	if err := syscall.Mkfifo(fifo, 0o600); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() {
		f, err := SecureOpenAppend(fifo)
		if err == nil {
			_ = f.Close()
		}
		done <- err
	}()
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("expected a fifo to be refused")
		}
	case <-time.After(5 * time.Second):
		// Release the blocked goroutine before failing.
		if rfd, err := syscall.Open(fifo, syscall.O_RDONLY|syscall.O_NONBLOCK, 0); err == nil {
			defer func() { _ = syscall.Close(rfd) }()
		}
		t.Fatal("SecureOpenAppend blocked on a fifo with no reader")
	}
}

func TestSecureOpenAppendFdErrorPaths(t *testing.T) {
	path := filepath.Join(t.TempDir(), "s.jsonl")
	origStat, origChmod := statFile, chmodFile
	t.Cleanup(func() { statFile, chmodFile = origStat, origChmod })

	statFile = func(*os.File) (os.FileInfo, error) { return nil, errors.New("stat failed") }
	if _, err := SecureOpenAppend(path); err == nil || err.Error() != "stat failed" {
		t.Fatalf("err = %v", err)
	}

	statFile = origStat
	chmodFile = func(*os.File, os.FileMode) error { return errors.New("chmod failed") }
	if _, err := SecureOpenAppend(path); err == nil || err.Error() != "chmod failed" {
		t.Fatalf("err = %v", err)
	}
}

func TestSecureOpenAppendDirCreateError(t *testing.T) {
	dir := t.TempDir()
	blocker := filepath.Join(dir, "file")
	if err := os.WriteFile(blocker, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	// Parent "directory" is a regular file → MkdirAll fails.
	if _, err := SecureOpenAppend(filepath.Join(blocker, "x.jsonl")); err == nil {
		t.Fatal("expected error")
	}
}

func TestLoadANSLatin1(t *testing.T) {
	path := filepath.Join(t.TempDir(), "art.ans")
	raw := []byte{0x1b, '[', '3', '1', 'm', 0xC9, 0xCD, 0xBB}
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}
	got, err := LoadANS(path)
	if err != nil {
		t.Fatal(err)
	}
	want := "\x1b[31mÉÍ»"
	if got != want {
		t.Fatalf("got %q want %q", got, want)
	}
	if _, err := LoadANS(filepath.Join(t.TempDir(), "missing.ans")); err == nil {
		t.Fatal("expected error")
	}
}

func TestLoadTxt(t *testing.T) {
	path := filepath.Join(t.TempDir(), "f.txt")
	if err := os.WriteFile(path, []byte("héllo\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	got, err := LoadTxt(path)
	if err != nil || got != "héllo\n" {
		t.Fatalf("got %q err %v", got, err)
	}
	if _, err := LoadTxt(filepath.Join(t.TempDir(), "missing.txt")); err == nil {
		t.Fatal("expected error")
	}
}

func TestLoadPaletteDefault(t *testing.T) {
	got, err := LoadPalette("")
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 16 || got[9] != ansi.DefaultPalette[9] {
		t.Fatalf("got %v", got)
	}
	// Mutating the copy must not touch the shared default.
	got[0] = 42
	if ansi.DefaultPalette[0] == 42 {
		t.Fatal("default palette mutated")
	}
}

func TestLoadPaletteFromFile(t *testing.T) {
	path := filepath.Join(t.TempDir(), "pal.json")
	if err := os.WriteFile(path, []byte("[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,255]"), 0o600); err != nil {
		t.Fatal(err)
	}
	got, err := LoadPalette(path)
	if err != nil {
		t.Fatal(err)
	}
	if got[15] != 255 || got[3] != 3 {
		t.Fatalf("got %v", got)
	}
}

func TestLoadPaletteErrors(t *testing.T) {
	dir := t.TempDir()
	cases := map[string]string{
		"short.json":    "[1,2,3]",
		"notlist.json":  `{"a":1}`,
		"badjson.json":  "{",
		"float.json":    "[0.5,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]",
		"range.json":    "[999,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]",
		"negative.json": "[-1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]",
		"string.json":   `["a",1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]`,
	}
	for name, content := range cases {
		path := filepath.Join(dir, name)
		if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err := LoadPalette(path); err == nil {
			t.Fatalf("%s: expected error", name)
		}
	}
	if _, err := LoadPalette(filepath.Join(dir, "missing.json")); err == nil {
		t.Fatal("expected read error")
	}
}

// TestLoadTxtUniversalNewlines pins Path.read_text's text-mode newline
// translation; expected values are provide.uterm.file_io.load_txt.
func TestLoadTxtUniversalNewlines(t *testing.T) {
	path := filepath.Join(t.TempDir(), "f.txt")
	for in, want := range map[string]string{
		"a\r\nb\rc\n\r\n\r\rx": "a\nb\nc\n\n\n\nx",
		"\ufeffhi":             "\ufeffhi",
		"\ufffd":               "\ufffd",
	} {
		if err := os.WriteFile(path, []byte(in), 0o600); err != nil {
			t.Fatal(err)
		}
		if got, err := LoadTxt(path); err != nil || got != want {
			t.Errorf("LoadTxt(%q) = %q, %v, want %q", in, got, err, want)
		}
	}
}

// TestLoadTxtRejectsInvalidUTF8 covers the inputs load_txt raises
// UnicodeDecodeError on.
func TestLoadTxtRejectsInvalidUTF8(t *testing.T) {
	path := filepath.Join(t.TempDir(), "f.txt")
	for _, in := range []string{"\xff", "\xed\xa0\x80", "\xc0\x80", "abc\xe2\x82"} {
		if err := os.WriteFile(path, []byte(in), 0o600); err != nil {
			t.Fatal(err)
		}
		if got, err := LoadTxt(path); err == nil {
			t.Errorf("LoadTxt(%q) = %q, want an error", in, got)
		}
	}
}

// TestLoadPaletteIntegerLiterals pins which JSON spellings count as an integer.
// Expected values are provide.uterm.file_io.load_palette: json.loads yields an
// int for "-0", a float for "1.0" and "1e0", and Python's bool is an int.
func TestLoadPaletteIntegerLiterals(t *testing.T) {
	path := filepath.Join(t.TempDir(), "pal.json")
	const rest = " , 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]"
	for literal, want := range map[string]int{"true": 1, "false": 0, "-0": 0, "255": 255} {
		if err := os.WriteFile(path, []byte("[ "+literal+rest), 0o600); err != nil {
			t.Fatal(err)
		}
		if got, err := LoadPalette(path); err != nil || got[0] != want {
			t.Errorf("entry %s = %v, %v, want %d", literal, got, err, want)
		}
	}
	for _, literal := range []string{"1.0", "-0.0", "1e0", "256", "-1", "null", `"1"`, "99999999999999999999999"} {
		if err := os.WriteFile(path, []byte("[ "+literal+rest), 0o600); err != nil {
			t.Fatal(err)
		}
		if got, err := LoadPalette(path); err == nil {
			t.Errorf("entry %s = %v, want an error", literal, got)
		}
	}
}

// TestLoadPaletteCorpus replays the shared palette corpus, recorded from Python
// by packages/provide-uterm-ts/testdata/gen_fileio_golden.py. Each palette is
// also used, because a value can load and still print wrongly.
func TestLoadPaletteCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "fileio_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Palette []struct {
			Name    string  `json:"name"`
			Text    string  `json:"text"`
			Palette []int   `json:"palette"`
			Error   *string `json:"error"`
			SGR     string  `json:"sgr"`
		} `json:"palette"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Palette) == 0 {
		t.Fatal("empty palette corpus")
	}
	path := filepath.Join(t.TempDir(), "pal.json")
	for _, c := range corpus.Palette {
		if err := os.WriteFile(path, []byte(c.Text), 0o600); err != nil {
			t.Fatal(err)
		}
		got, err := LoadPalette(path)
		if c.Error != nil {
			if err == nil || err.Error() != *c.Error {
				t.Errorf("%s: %v, %v; want error %q", c.Name, got, err, *c.Error)
			}
			continue
		}
		if err != nil || !slices.Equal(got, c.Palette) {
			t.Errorf("%s: %v, %v; want %v", c.Name, got, err, c.Palette)
			continue
		}
		if sgr := ansi.UpgradeTo256("\x1b[30m\x1b[31m", got); sgr != c.SGR {
			t.Errorf("%s: sgr = %q, want %q", c.Name, sgr, c.SGR)
		}
	}
}

func modeOf(t *testing.T, path string) os.FileMode {
	t.Helper()
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	return info.Mode().Perm()
}

func fileOfMode(t *testing.T, mode os.FileMode) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "token")
	if err := os.WriteFile(path, []byte("a longer one than the next"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(path, mode); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestWritePrivate(t *testing.T) {
	made := filepath.Join(t.TempDir(), "made")
	there := fileOfMode(t, 0o644)
	for _, path := range []string{made, there} {
		if err := WritePrivate(path, []byte("next")); err != nil {
			t.Fatal(err)
		}
		if raw, _ := os.ReadFile(path); string(raw) != "next" || modeOf(t, path) != 0o600 {
			t.Errorf("%s: %q, %o", path, raw, modeOf(t, path))
		}
	}
	if err := WritePrivate(filepath.Join(made, "below a file"), nil); err == nil {
		t.Error("written below a file")
	}
}

// What others can read is not written before they are kept out.
func TestWritePrivateKeepsOthersOutFirst(t *testing.T) {
	path := fileOfMode(t, 0o644)
	change := chmodFile
	t.Cleanup(func() { chmodFile = change })
	refused := errors.New("not yours")
	chmodFile = func(*os.File, os.FileMode) error { return refused }
	if err := WritePrivate(path, []byte("next")); !errors.Is(err, refused) {
		t.Errorf("%v", err)
	}
	if raw, _ := os.ReadFile(path); string(raw) != "a longer one than the next" {
		t.Errorf("%q", raw)
	}
}

func TestKeepToOwner(t *testing.T) {
	for before, after := range map[os.FileMode]os.FileMode{
		0o644: 0o600, 0o640: 0o600, 0o604: 0o600, 0o666: 0o600, 0o755: 0o600, 0o610: 0o600, 0o601: 0o600,
		0o400: 0o400, 0o700: 0o700,
	} {
		path := fileOfMode(t, before)
		KeepToOwner(path)
		if got := modeOf(t, path); got != after {
			t.Errorf("%o: %o, want %o", before, got, after)
		}
	}
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o755); err != nil { //nolint:gosec // others may, which is the point
		t.Fatal(err)
	}
	KeepToOwner(dir)
	if got := modeOf(t, dir); got != 0o755 {
		t.Errorf("a directory: %o", got)
	}
}

func TestKeepToOwnerSaysWhatItCannotChange(t *testing.T) {
	change, before := chmodPath, logger
	t.Cleanup(func() { chmodPath, logger = change, before })
	if logger() == nil {
		t.Fatal("nobody is told")
	}
	chmodPath = func(string, os.FileMode) error { return errors.New("not yours") }
	var log bytes.Buffer
	logger = func() *slog.Logger { return slog.New(slog.NewTextHandler(&log, nil)) }
	KeepToOwner(filepath.Join(t.TempDir(), "missing"))
	if log.Len() > 0 {
		t.Errorf("a missing file is told of: %s", log.String())
	}
	KeepToOwner(fileOfMode(t, 0o644))
	if !strings.Contains(log.String(), "others_may_use_private_file") {
		t.Errorf("%s", log.String())
	}
}
